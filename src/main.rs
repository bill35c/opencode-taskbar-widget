#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod data;
mod pod;

use serde_json::{json, Value};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tao::dpi::LogicalSize;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Icon as WindowIcon, WindowBuilder};
use tray_icon::menu::{Menu, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon as TrayIcon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use wry::{WebContext, WebViewBuilder, WebViewBuilderExtWindows};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateRoundRectRgn, CreateSolidBrush, DeleteObject, FillRect, SetWindowRgn, HDC,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowLongPtrW, SendMessageW, SetClassLongPtrW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, SystemParametersInfoW, GCLP_HBRBACKGROUND, GWL_STYLE,
    SPI_GETWORKAREA,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WM_ERASEBKGND,
    WM_NCCALCSIZE,
    WM_SIZE, WS_BORDER, WS_CAPTION, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_DLGFRAME,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};

type SubclassProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM, usize, usize) -> LRESULT;

#[link(name = "comctl32")]
extern "system" {
    fn SetWindowSubclass(hwnd: HWND, pfn: Option<SubclassProc>, id: usize, data: usize) -> i32;
    fn DefSubclassProc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT;
}

/// Убирает у окна внутренние поля tao (8 px слева/справа/снизу): клиентская область = всё окно,
/// чтобы WebView2 заполнял его целиком и нигде не проступал фон.
unsafe extern "system" fn client_subclass(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    match msg {
        WM_NCCALCSIZE => {
            if wp != 0 {
                return 0;
            }
            DefSubclassProc(hwnd, msg, wp, lp)
        }
        WM_ERASEBKGND => {
            let hdc = wp as HDC;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let brush = CreateSolidBrush(0x0024_2120);
            if !brush.is_null() {
                FillRect(hdc, &rc, brush);
                DeleteObject(brush);
            }
            1
        }
        _ => DefSubclassProc(hwnd, msg, wp, lp),
    }
}

const WIN_W: f64 = 354.0;
const WIN_H: f64 = 596.0;

#[derive(Default)]
struct Snap {
    usage: Option<data::Usage>,
    local: Option<data::Local>,
    error: Option<String>,
    paused: bool,
    hide_model: bool,
    email: String,
    org: String,
}

enum UserEvent {
    Push(Value),
    Ipc(String),
    ShowFromTray,
    Toggle,
    Refresh,
    Quit,
}

fn build_json(s: &Snap) -> Value {
    let local = s.local.as_ref();
    let usage = s.usage.as_ref();
    // 5h timer: the window starts at the first paid Go request in the local DB
    // (opencode-go/*, non-free); free models do not start the timer. Dollar
    // amounts still come from the API; week/month windows are untouched.
    let mut windows = usage.map(|u| u.windows.clone());
    if let (Some(w), Some(l)) = (windows.as_mut(), local) {
        if l.paid_5h_resets > 0 {
            if let Some(five) = w.get_mut("5h").and_then(Value::as_object_mut) {
                five.insert("startsAt".into(), json!(l.paid_5h_start));
                five.insert("resetsAt".into(), json!(l.paid_5h_resets));
                five.insert("localTimer".into(), json!(true));
            }
        }
    }
    json!({
        "updatedAt": data::now_ms(),
        "account": {
            "email": s.email,
            "org": if s.org.is_empty() { "Personal" } else { &s.org },
            "plan": usage.map(|u| u.plan.clone()).unwrap_or_default(),
        },
        "windows": windows,
        "models": local.map(|l| l.models.clone()).unwrap_or_default(),
        "modelsScope": local.map(|l| l.models_scope.clone()).unwrap_or_default(),
        "rates": {
            "req": local.map(|l| l.req_min).unwrap_or(0.0),
            "reqPeak": local.map(|l| l.req_peak).unwrap_or(10),
            "tok": local.map(|l| l.tok_min).unwrap_or(0.0),
            "tokPeak": local.map(|l| l.tok_peak).unwrap_or(1000.0),
        },
        "hist": local.map(|l| l.hist.clone()).unwrap_or_else(|| vec![0u32; 60]),
        "costMonth": usage.map(|u| u.cost_month).unwrap_or(0.0),
        "sessionsToday": local.map(|l| l.sessions_today).unwrap_or(0),
        "live": !s.paused,
        "lang": data::ui_lang(),
        "showModel": !s.hide_model,
        "ok": s.error.is_none(),
        "error": s.error,
        "fetchedAt": usage.map(|u| u.fetched_at).unwrap_or(0),
    })
}

/// Один экземпляр виджета на пользователя (именованный мьютекс).
fn already_running() -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let name: Vec<u16> = "dev.opencode.limits.widget\0".encode_utf16().collect();
    unsafe {
        let h = CreateMutexW(core::ptr::null(), 1, name.as_ptr());
        if h.is_null() {
            return false;
        }
        // хэндл живёт до конца процесса
        let _ = h;
        GetLastError() == ERROR_ALREADY_EXISTS
    }
}

fn push_state(proxy: &EventLoopProxy<UserEvent>, snap: &Arc<Mutex<Snap>>) {
    let v = {
        let guard = match snap.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        build_json(&guard)
    };
    let _ = proxy.send_event(UserEvent::Push(v));
    pod::invalidate();
}

fn eval_push(webview: &wry::WebView, v: &Value) {
    let msg = json!({ "type": "data", "payload": v }).to_string();
    // JSON-строка как JS-литерал, затем JSON.parse — безопасно для любых символов
    let lit = match serde_json::to_string(&msg) {
        Ok(s) => s,
        Err(_) => return,
    };
    let script = format!("window.__ocPush && window.__ocPush(JSON.parse({lit}))");
    let _ = webview.evaluate_script(&script);
}

fn eval_simple(webview: &wry::WebView, script: &str) {
    let _ = webview.evaluate_script(script);
}

/// Запускает анимацию появления из центра виджета. Возвращает стартовое e и состояние анимации.
fn start_open(
    window: &tao::window::Window,
    webview: &wry::WebView,
    cur_e: f32,
) -> (f32, WinAnim) {
    let e0 = if cur_e > MIN_E { cur_e } else { MIN_E };
    anim_frame(window, webview, widget_center(), e0);
    window.set_visible(true);
    window.set_focus();
    unsafe { SetForegroundWindow(window.hwnd() as HWND) };
    eval_simple(webview, "window.__ocShow && window.__ocShow()");
    (
        e0,
        WinAnim {
            open: true,
            t0: Instant::now(),
            from: e0,
            dur_ms: OPEN_MS as f32,
        },
    )
}

/// Запускает анимацию сворачивания в центр виджета.
fn start_close(webview: &wry::WebView, cur_e: f32) -> (f32, WinAnim) {
    let e0 = cur_e.max(0.01);
    eval_simple(webview, "window.__ocHide && window.__ocHide()");
    (
        e0,
        WinAnim {
            open: false,
            t0: Instant::now(),
            from: e0,
            dur_ms: CLOSE_MS as f32,
        },
    )
}

// ---------------------------------------------------------------- icon

fn make_icon_rgba(size: u32) -> Vec<u8> {
    let mut px = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;
    let c = (s - 1.0) / 2.0;
    let half = s * 0.30; // полуразмер фона
    let corner = s * 0.20;
    let rr = s * 0.235; // радиус кольца
    let th = s * 0.052; // половина толщины кольца

    let bg = [38.0f32, 39.0, 43.0];
    let ring_col = [87.0f32, 199.0, 255.0];

    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - c;
            let dy = y as f32 - c;

            // скруглённый квадрат (SDF)
            let qx = dx.abs() - (half - corner);
            let qy = dy.abs() - (half - corner);
            let d_bg = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt()
                + qx.max(qy).min(0.0)
                - corner;
            let a_bg = (0.5 - d_bg).clamp(0.0, 1.0);

            // кольцо с разрывом
            let r = (dx * dx + dy * dy).sqrt();
            let d_ring = (r - rr).abs() - th;
            let mut a_ring = (0.5 - d_ring).clamp(0.0, 1.0);
            if a_ring > 0.0 {
                // разрыв в верхней-левой части (угол от -160° до -105°)
                let ang = dy.atan2(dx).to_degrees();
                let mut g = 1.0;
                if ang > -165.0 && ang < -112.0 {
                    g = 0.0;
                } else if (ang - -165.0).abs() < 6.0 {
                    g = ((ang - -171.0).abs() / 6.0).clamp(0.0, 1.0);
                } else if (ang - -112.0).abs() < 6.0 {
                    g = ((ang - -106.0).abs() / 6.0).clamp(0.0, 1.0);
                }
                a_ring *= g;
            }

            let a = a_ring + a_bg * (1.0 - a_ring);
            if a > 0.0 {
                let mix = |i: usize| -> u8 {
                    let v = (ring_col[i] * a_ring + bg[i] * a_bg * (1.0 - a_ring)) / a;
                    v.round().clamp(0.0, 255.0) as u8
                };
                let idx = ((y * size + x) * 4) as usize;
                px[idx] = mix(0);
                px[idx + 1] = mix(1);
                px[idx + 2] = mix(2);
                px[idx + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    px
}

fn work_area() -> RECT {
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            &mut rc as *mut RECT as *mut core::ffi::c_void,
            0,
        );
    }
    rc
}

/// Полный прямоугольник панели в физических пикселях (прижат к правому нижнему углу рабочей области).
fn full_rect(window: &tao::window::Window) -> (f32, f32, f32, f32) {
    let work = work_area();
    let s = window.scale_factor() as f32;
    let w = WIN_W as f32 * s;
    let h = WIN_H as f32 * s;
    let x = work.right as f32 - w - 4.0 * s;
    let y = work.bottom as f32 - h - 4.0 * s;
    (x, y, w, h)
}

/// Кадр анимации «большое окно сжимается в центр виджета»:
/// e = 1 — панель раскрыта на весь размер, e → 0 — схлопывается в точку в центре виджета.
/// Окно не меняет размер (WebView не переразмечается): двигается позиция + оконная область (регион)
/// + CSS transform scale у панели. За пределами сжатой панели ничего не рисуется — тёмного фона нет.
fn anim_frame(window: &tao::window::Window, webview: &wry::WebView, center: (i32, i32), e: f32) {
    let (x0, y0, w, h) = full_rect(window);
    let e = e.clamp(0.0, 1.0);
    let cx = center.0 as f32;
    let cy = center.1 as f32;
    let x = cx + (x0 - cx) * e;
    let y = cy + (y0 - cy) * e;
    let rw = (w * e).max(1.0);
    let rh = (h * e).max(1.0);
    let s = window.scale_factor() as f32;
    let hwnd = window.hwnd() as HWND;
    unsafe {
        let rad = (20.0 * s * e).round().max(2.0) as i32;
        let rgn = CreateRoundRectRgn(0, 0, rw.round() as i32 + 1, rh.round() as i32 + 1, rad, rad);
        if !rgn.is_null() {
            SetWindowRgn(hwnd, rgn, 1);
        }
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x.round() as i32,
            y.round() as i32,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    let js = format!("window.__ocScale && window.__ocScale({:.5})", e);
    eval_simple(webview, &js);
}

fn widget_center() -> (i32, i32) {
    pod::center().unwrap_or_else(|| {
        let w = work_area();
        (w.right - (32.0 * 1.0) as i32, w.bottom - 60)
    })
}

const OPEN_MS: u64 = 320;
const CLOSE_MS: u64 = 200;
const MIN_E: f32 = 0.045;
const FRAME_MS: u64 = 16;

/// Плавная кривая с мягким стартом и мягкой остановкой (easeInOutCubic).
fn ease_in_out_cubic(p: f32) -> f32 {
    if p < 0.5 {
        4.0 * p * p * p
    } else {
        let q = -2.0 * p + 2.0;
        1.0 - q * q * q / 2.0
    }
}

#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(period: u32) -> u32;
}

struct WinAnim {
    open: bool,
    t0: Instant,
    from: f32,
    dur_ms: f32,
}

/// Жив ли процесс с данным PID (по объекту процесса: SYNCHRONIZE + ожидание с нулевым таймаутом).
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if h.is_null() {
            return false;
        }
        // WAIT_TIMEOUT (0x102) = процесс ещё жив; WAIT_OBJECT_0 (0) = завершился
        let r = WaitForSingleObject(h, 0);
        CloseHandle(h);
        r == 0x102
    }
}

/// Запущен ли OpenCode Desktop (хотя бы один процесс opencode-desktop.exe).
fn opencode_desktop_running() -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == (-1isize as *mut core::ffi::c_void) {
            return true; // не смогли проверить — лучше не завершать виджет
        }
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = false;
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let end = pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(pe.szExeFile.len());
                let name = String::from_utf16_lossy(&pe.szExeFile[..end]).to_ascii_lowercase();
                if name == "opencode-desktop.exe" {
                    found = true;
                    break;
                }
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        found
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    std::panic::set_hook(Box::new(|info| {
        data::log(&format!("panic: {info}"));
    }));
    if already_running() {
        data::log("already running — exit");
        return Ok(());
    }
    // Аргументы managed-режима (запуск плагином OpenCode Desktop):
    //   --managed            виджет живёт только пока запущен OpenCode Desktop
    //   --parent-pid <pid>   дополнительно следить за конкретным процессом-родителем
    let args: Vec<String> = std::env::args().collect();
    let managed = args.iter().any(|a| a == "--managed");
    let parent_pid: u32 = args
        .iter()
        .position(|a| a == "--parent-pid")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    data::log("start");
    // config.json: читается при старте; создаётся один раз, если его ещё нет (существующий не перезаписывается)
    data::init_config();
    if managed {
        data::log(&format!(
            "managed mode: parent_pid={} (watchdog: opencode-desktop.exe)",
            parent_pid
        ));
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(1000));
            let alive = parent_pid > 0 && process_alive(parent_pid);
            if alive {
                continue;
            }
            if !opencode_desktop_running() {
                data::log("managed: OpenCode Desktop is not running — exit");
                std::process::exit(0);
            }
        });
    }
    // точный 1 мс таймер: кадры анимации приходят ровно каждые ~16 мс, без дрожания
    unsafe {
        timeBeginPeriod(1);
    }

    let snap: Arc<Mutex<Snap>> = Arc::new(Mutex::new(Snap::default()));

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    // --- окно ---
    let win_icon = WindowIcon::from_rgba(make_icon_rgba(64), 64, 64).ok();
    let mut wb = WindowBuilder::new()
        .with_title("OpenCode · Лимиты")
        .with_inner_size(LogicalSize::new(WIN_W, WIN_H))
        .with_decorations(false)
        .with_resizable(false)
        .with_always_on_top(true)
        .with_visible(false)
        .with_skip_taskbar(true);
    if let Some(ic) = win_icon {
        wb = wb.with_window_icon(Some(ic));
    }
    let window = wb.build(&event_loop)?;

    // Убираем у окна невидимую рамку/толстую рамку (из-за неё клиентская область
    // была меньше окна на 16x8 px и по краям просвечивал белый фон).
    {
        let hwnd = window.hwnd() as *mut core::ffi::c_void;
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
            let keep_visible = style & 0x1000_0000; // WS_VISIBLE, если окно уже показано
            let cut = WS_THICKFRAME | WS_CAPTION | WS_BORDER | WS_DLGFRAME | WS_MINIMIZEBOX
                | WS_MAXIMIZEBOX | WS_SYSMENU;
            let new_style = (style & !cut) | WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS | keep_visible;
            SetWindowLongPtrW(hwnd, GWL_STYLE, new_style as isize);
            // тёмная кисть класса — белый фон не мелькнёт даже на кадр
            let brush = CreateSolidBrush(0x0024_2120); // BGR(32,33,36)
            SetClassLongPtrW(hwnd, GCLP_HBRBACKGROUND, brush as isize);
            // после снятия рамки подгоняем внешний размер окна ровно под клиентскую область
            let scale = window.scale_factor();
            let pw = (WIN_W * scale).round() as i32;
            let ph = (WIN_H * scale).round() as i32;
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                pw,
                ph,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }

    // --- webview ---
    let mut web_ctx = WebContext::new(Some(data::data_dir().join("webview2")));
    let ipc_proxy = proxy.clone();
    let args = if let Ok(custom) = std::env::var("OC_LIMITS_ARGS") {
        custom
    } else if std::env::var_os("OC_LIMITS_GPU").is_some() {
        "--disable-features=msWebOOUI,msPdfOOUI".to_string()
    } else {
        // single-process + software rendering: 3 процесса вместо 7 и ~75 МБ private memory
        "--single-process --disable-gpu --disable-crash-reporter --disable-features=msWebOOUI,msPdfOOUI".to_string()
    };
    // The panel is a single embedded document: only the initial NavigateToString load
    // (reported as a data:text/html URL) is allowed; any later navigation is blocked.
    let first_nav = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let nav_guard = first_nav.clone();
    let webview = WebViewBuilder::new_with_web_context(&mut web_ctx)
        .with_html(include_str!("../web/index.html"))
        .with_background_color((32, 33, 36, 255))
        .with_additional_browser_args(args.as_str())
        .with_browser_accelerator_keys(false)
        .with_default_context_menus(false)
        .with_navigation_handler(move |uri| {
            nav_guard.swap(false, std::sync::atomic::Ordering::SeqCst)
                && (uri.is_empty() || uri.starts_with("data:text/html") || uri == "about:blank")
        })
        .with_new_window_req_handler(|_uri, _features| wry::NewWindowResponse::Deny)
        .with_ipc_handler(move |req| {
            let body = req.body().to_string();
            // IPC messages are tiny JSON objects (ready / refresh / live / settings / hide)
            if body.len() <= 4096 {
                let _ = ipc_proxy.send_event(UserEvent::Ipc(body));
            }
        })
        .build(&window)?;

    // Клиентская область = всё окно: пересчитываем размер WebView2 на полный размер окна.
    unsafe {
        let hwnd = window.hwnd() as HWND;
        SetWindowSubclass(hwnd, Some(client_subclass), 1, 0);
        let scale = window.scale_factor();
        let pw = (WIN_W * scale).round() as i32;
        let ph = (WIN_H * scale).round() as i32;
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            pw,
            ph,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        let lparam = (((ph as u32) & 0xFFFF) << 16) | ((pw as u32) & 0xFFFF);
        SendMessageW(hwnd, WM_SIZE, 0, lparam as isize);
    }

    // --- трей ---
    let tray = {
        let icon = TrayIcon::from_rgba(make_icon_rgba(32), 32, 32)?;
        let ru = data::ui_lang() == "ru";
        let menu = Menu::new();
        let _ = menu.append_items(&[
            &MenuItem::with_id("toggle", if ru { "Открыть / скрыть" } else { "Open / hide" }, true, None),
            &MenuItem::with_id("refresh", if ru { "Обновить" } else { "Refresh" }, true, None),
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id("quit", if ru { "Выход" } else { "Exit" }, true, None),
        ]);
        TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(if ru {
                "OpenCode · лимиты (ЛКМ — открыть)"
            } else {
                "OpenCode limits (left click to open)"
            })
            .with_icon(icon)
            .with_menu_on_left_click(false)
            .build()?
    };

    // --- виджет на панели задач (нативное GDI+ окно) ---
    pod::init(snap.clone(), proxy.clone());
    pod::start();

    // --- потоки данных ---
    let (usage_tx, usage_rx) = mpsc::channel::<()>();

    // локальная активность (SQLite) каждые 1.5 c
    {
        let snap = snap.clone();
        let proxy = proxy.clone();
        let local_ms = data::cfg().activity_poll_ms.max(300);
        std::thread::spawn(move || {
            let mut last_err = String::new();
            loop {
                let paused = snap.lock().map(|s| s.paused).unwrap_or(false);
                if !paused {
                    match data::read_local() {
                        Ok(local) => {
                            if let Ok(mut g) = snap.lock() {
                                g.local = Some(local);
                            }
                            push_state(&proxy, &snap);
                        }
                        Err(e) => {
                            if e != last_err {
                                data::log(&format!("local: {e}"));
                                last_err = e;
                            }
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(local_ms));
            }
        });
    }

    // лимиты аккаунта (opencode.ai) раз в usage_poll_seconds + при открытии панели
    {
        let snap = snap.clone();
        let proxy = proxy.clone();
        let initial_tx = usage_tx.clone();
        let poll_secs = data::cfg().usage_poll_seconds.max(15);
        std::thread::spawn(move || {
            let _ = initial_tx.send(());
            let mut last_fetch: Option<Instant> = None;
            let mut last_err = String::new();
            loop {
                let paused = snap.lock().map(|s| s.paused).unwrap_or(false);
                let wait = match last_fetch {
                    Some(t) if !paused => Duration::from_secs(poll_secs)
                        .saturating_sub(t.elapsed())
                        .max(Duration::from_millis(80)),
                    _ => Duration::from_millis(400),
                };
                let signal = match usage_rx.recv_timeout(wait) {
                    Ok(()) => true,
                    Err(RecvTimeoutError::Timeout) => false,
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                if snap.lock().map(|s| s.paused).unwrap_or(false) {
                    continue;
                }
                let elapsed = last_fetch
                    .map(|t| t.elapsed())
                    .unwrap_or(Duration::from_secs(999));
                if signal && elapsed < Duration::from_secs(8) {
                    continue;
                }
                if !signal && elapsed < Duration::from_secs(poll_secs.saturating_sub(5).max(1)) {
                    continue;
                }
                last_fetch = Some(Instant::now());
                let result = data::read_cred().and_then(|cred| {
                    let u = data::fetch_usage(&cred)?;
                    Ok((cred, u))
                });
                match result {
                    Ok((cred, usage)) => {
                        if last_err.is_empty() {
                            data::log(&format!(
                                "usage ok: plan={} 5h={:.2}/{:.2} week={:.2}/{:.2} month={:.2}/{:.2}",
                                usage.plan,
                                usage.windows["5h"]["used"].as_f64().unwrap_or(0.0),
                                usage.windows["5h"]["limit"].as_f64().unwrap_or(0.0),
                                usage.windows["week"]["used"].as_f64().unwrap_or(0.0),
                                usage.windows["week"]["limit"].as_f64().unwrap_or(0.0),
                                usage.windows["month"]["used"].as_f64().unwrap_or(0.0),
                                usage.windows["month"]["limit"].as_f64().unwrap_or(0.0),
                            ));
                        }
                        last_err.clear();
                        if let Ok(mut g) = snap.lock() {
                            g.usage = Some(usage);
                            g.error = None;
                            g.email = cred.email;
                            g.org = cred.org_name;
                        }
                    }
                    Err(e) => {
                        if e != last_err {
                            data::log(&format!("usage error: {e}"));
                            last_err = e.clone();
                        }
                        if let Ok(mut g) = snap.lock() {
                            g.error = Some(e);
                        }
                    }
                }
                push_state(&proxy, &snap);
            }
        });
    }

    let show_env = std::env::var_os("OC_LIMITS_SHOW").is_some();
    let pin = std::env::var_os("OC_LIMITS_PIN").is_some();
    let mut last_blur: Option<Instant> = None;
    let mut last_toggle: Option<Instant> = None;
    let mut shown_at: Option<Instant> = None;
    let mut anim: Option<WinAnim> = None;
    let mut cur_e: f32 = 0.0;
    let mut had_focus = false;
    let mut first_show = show_env;
    let mut last_frame = Instant::now() - Duration::from_millis(FRAME_MS);

    event_loop.run(move |event, _, control_flow| {
        // держим WebContext и трей живыми
        let _ = (&web_ctx, &tray);

        let tick = Instant::now();
        let mut next_wake = tick + Duration::from_millis(90);
        // Кадр анимации «панель растёт из виджета / сжимается в виджет».
        // Строго фиксированный шаг 60 Гц: собственные WM_MOVE/WM_SIZE события от
        // SetWindowPos не должны вызывать внеочередные кадры (иначе движение рваное).
        if anim.is_some() {
            let due = last_frame + Duration::from_millis(FRAME_MS);
            if tick >= due {
                last_frame = tick;
                if let Some(a) = anim.take() {
                    let elapsed = tick.duration_since(a.t0).as_secs_f32() * 1000.0;
                    let p = (elapsed / a.dur_ms).clamp(0.0, 1.0);
                    let k = ease_in_out_cubic(p);
                    let e = if a.open {
                        a.from + (1.0 - a.from) * k
                    } else {
                        a.from * (1.0 - k)
                    };
                    cur_e = e;
                    anim_frame(&window, &webview, widget_center(), e);
                    if p >= 1.0 {
                        if a.open {
                            cur_e = 1.0;
                            anim_frame(&window, &webview, widget_center(), 1.0);
                        } else {
                            cur_e = 0.0;
                            anim_frame(&window, &webview, widget_center(), 0.0);
                            window.set_visible(false);
                        }
                    } else {
                        anim = Some(a);
                last_frame = Instant::now() - Duration::from_millis(FRAME_MS);
                        next_wake = tick + Duration::from_millis(FRAME_MS);
                    }
                }
            } else {
                next_wake = due;
            }
        }
        *control_flow = ControlFlow::WaitUntil(next_wake);
        // если explorer перезапустился и дочерний виджет исчез — пересоздаём его в новой панели задач
        pod::heartbeat();

        // трей-события
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                let _ = proxy.send_event(UserEvent::ShowFromTray);
            }
        }
        while let Ok(ev) = tray_icon::menu::MenuEvent::receiver().try_recv() {
            match ev.id().0.as_str() {
                "toggle" => {
                    let _ = proxy.send_event(UserEvent::Toggle);
                }
                "refresh" => {
                    let _ = usage_tx.send(());
                }
                "quit" => {
                    *control_flow = ControlFlow::Exit;
                }
                _ => {}
            }
        }

        match event {
            Event::NewEvents(StartCause::Init) if first_show => {
                first_show = false;
                had_focus = false;
                shown_at = Some(Instant::now());
                let (e, a) = start_open(&window, &webview, 0.0);
                cur_e = e;
                anim = Some(a);
                last_frame = Instant::now() - Duration::from_millis(FRAME_MS);
                *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(8));
                let _ = usage_tx.send(());
            }
            Event::WindowEvent {
                event: WindowEvent::Focused(true),
                ..
            } => {
                had_focus = true;
            }
            Event::UserEvent(UserEvent::Push(v)) => {
                eval_push(&webview, &v);
            }
            Event::UserEvent(UserEvent::Refresh) => {
                let _ = usage_tx.send(());
            }
            Event::UserEvent(UserEvent::Quit) => {
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(UserEvent::ShowFromTray) => {
                let now = Instant::now();
                let debounced = last_toggle
                    .map(|t| now.duration_since(t) < Duration::from_millis(320))
                    .unwrap_or(false);
                let closing = matches!(&anim, Some(a) if !a.open);
                let showing = window.is_visible() && !closing;
                if debounced {
                    // эхо от клика/дабл-клика — игнорируем
                } else if showing {
                    last_toggle = Some(now);
                    had_focus = false;
                    last_blur = None;
                    let (e, a) = start_close(&webview, cur_e);
                    cur_e = e;
                    anim = Some(a);
                last_frame = Instant::now() - Duration::from_millis(FRAME_MS);
                    *control_flow = ControlFlow::WaitUntil(now + Duration::from_millis(8));
                } else if last_blur
                    .map(|t| t.elapsed() < Duration::from_millis(280))
                    .unwrap_or(false)
                {
                    // клик по трею сразу после потери фокуса — это закрытие панели
                    last_blur = None;
                } else {
                    last_toggle = Some(now);
                    had_focus = false;
                    last_blur = None;
                    shown_at = Some(now);
                    let from = if window.is_visible() { cur_e } else { 0.0 };
                    let (e, a) = start_open(&window, &webview, from);
                    cur_e = e;
                    anim = Some(a);
                last_frame = Instant::now() - Duration::from_millis(FRAME_MS);
                    *control_flow = ControlFlow::WaitUntil(now + Duration::from_millis(8));
                }
            }
            Event::UserEvent(UserEvent::Toggle) => {
                let now = Instant::now();
                let debounced = last_toggle
                    .map(|t| now.duration_since(t) < Duration::from_millis(320))
                    .unwrap_or(false);
                let closing = matches!(&anim, Some(a) if !a.open);
                let showing = window.is_visible() && !closing;
                if debounced {
                    // защита от двойного срабатывания
                } else if showing {
                    last_toggle = Some(now);
                    had_focus = false;
                    last_blur = None;
                    let (e, a) = start_close(&webview, cur_e);
                    cur_e = e;
                    anim = Some(a);
                last_frame = Instant::now() - Duration::from_millis(FRAME_MS);
                    *control_flow = ControlFlow::WaitUntil(now + Duration::from_millis(8));
                } else if last_blur
                    .map(|t| t.elapsed() < Duration::from_millis(350))
                    .unwrap_or(false)
                {
                    // клик по виджету на панели задач сначала снимает фокус с панели
                    // (она уже начала закрываться по blur) — не открываем её заново
                    last_blur = None;
                    last_toggle = Some(now);
                } else {
                    last_toggle = Some(now);
                    had_focus = false;
                    last_blur = None;
                    shown_at = Some(now);
                    let from = if window.is_visible() { cur_e } else { 0.0 };
                    let (e, a) = start_open(&window, &webview, from);
                    cur_e = e;
                    anim = Some(a);
                last_frame = Instant::now() - Duration::from_millis(FRAME_MS);
                    *control_flow = ControlFlow::WaitUntil(now + Duration::from_millis(8));
                }
            }
            Event::UserEvent(UserEvent::Ipc(body)) => {
                if let Ok(v) = serde_json::from_str::<Value>(&body) {
                    match v.get("type").and_then(Value::as_str).unwrap_or("") {
                        "ready" => {
                            // страница готова — отдаём снимок
                            if let Ok(g) = snap.lock() {
                                eval_push(&webview, &build_json(&g));
                            }
                        }
                        "refresh" => {
                            let _ = usage_tx.send(());
                        }
                        "live" => {
                            let enabled = v
                                .pointer("/payload/enabled")
                                .and_then(Value::as_bool)
                                .unwrap_or(true);
                            if let Ok(mut g) = snap.lock() {
                                g.paused = !enabled;
                            }
                            if enabled {
                                let _ = usage_tx.send(());
                            }
                            push_state(&proxy, &snap);
                        }
                        "settings" => {
                            if let Some(show) = v.pointer("/payload/showModel").and_then(Value::as_bool) {
                                if let Ok(mut g) = snap.lock() {
                                    g.hide_model = !show;
                                }
                                push_state(&proxy, &snap);
                            }
                        }
                        "hide" => {
                            let closing = matches!(&anim, Some(a) if !a.open);
                            if window.is_visible() && !closing {
                                let (e, a) = start_close(&webview, cur_e);
                                cur_e = e;
                                anim = Some(a);
                last_frame = Instant::now() - Duration::from_millis(FRAME_MS);
                                *control_flow =
                                    ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(8));
                            }
                        }
                        _ => {}
                    }
                }
            }
            Event::WindowEvent {
                event: WindowEvent::Focused(false),
                ..
            } => {
                let settled = shown_at
                    .map(|t| t.elapsed() >= Duration::from_millis(350))
                    .unwrap_or(true);
                let closing = matches!(&anim, Some(a) if !a.open);
                if window.is_visible() && !closing && had_focus && !pin && settled {
                    had_focus = false;
                    last_blur = Some(Instant::now());
                    let (e, a) = start_close(&webview, cur_e);
                    cur_e = e;
                    anim = Some(a);
                last_frame = Instant::now() - Duration::from_millis(FRAME_MS);
                    *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(8));
                }
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                let closing = matches!(&anim, Some(a) if !a.open);
                if window.is_visible() && !closing {
                    let (e, a) = start_close(&webview, cur_e);
                    cur_e = e;
                    anim = Some(a);
                last_frame = Instant::now() - Duration::from_millis(FRAME_MS);
                    *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(8));
                }
            }
            Event::LoopDestroyed => {
                data::log("exit");
            }
            _ => {}
        }
    });
}
