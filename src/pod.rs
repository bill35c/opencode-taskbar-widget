//! Виджет на панели задач — 1:1 с пилюлей из прототипа (index.html, .tray-pill):
//! [бейдж модели] | (5ч) (7д) (30д)
//! Рисуется нативно GDI+ в layered-окно (per-pixel alpha), поэтому без второго WebView.
//! Анимации: плавные дуги при обновлении данных, hover-подсветка, схлопывание бейджа модели.

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use serde_json::Value;
use tao::event_loop::EventLoopProxy;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Accessibility::SetWinEventHook;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::{Snap, UserEvent};

static SNAP: OnceLock<Arc<Mutex<Snap>>> = OnceLock::new();
static PROXY: OnceLock<Mutex<EventLoopProxy<UserEvent>>> = OnceLock::new();
static POD_HWND: AtomicIsize = AtomicIsize::new(0);
static STATE: Mutex<Option<PodState>> = Mutex::new(None);

const WM_APP_INVALIDATE: u32 = WM_APP + 1;

// Геометрия пилюли из прототипа (CSS px):
const PILL_H: f32 = 32.0;
const PAD_L: f32 = 5.0;
const PAD_R: f32 = 10.0;
const BADGE: f32 = 24.0;
const BADGE_Y: f32 = 4.0;
const GAP: f32 = 8.0;
const SEP_W: f32 = 1.0;
const RING: f32 = 24.0;
const RING_GAP: f32 = 5.0;
const MODEL_W: f32 = BADGE + GAP + SEP_W + GAP; // 41
const RINGS_W: f32 = RING * 3.0 + RING_GAP * 2.0; // 82
const W_FULL: f32 = PAD_L + MODEL_W + RINGS_W + PAD_R; // 138
const W_MIN: f32 = PAD_L + RINGS_W + PAD_R; // 97
/// Пилюля на панели задач на 30% крупнее прототипа (пропорционально).
const UI_SCALE: f32 = 1.3;

// ---------------------------------------------------------------- GDI+ FFI

type Gp = *mut c_void;

#[repr(C)]
struct GdiplusStartupInput {
    version: u32,
    debug_callback: *mut c_void,
    suppress_bg: i32,
    suppress_codecs: i32,
}

#[repr(C)]
struct RectF {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

#[repr(C)]
struct PointF {
    x: f32,
    y: f32,
}

#[link(name = "gdiplus")]
extern "system" {
    fn GdiplusStartup(token: *mut usize, input: *const GdiplusStartupInput, output: *mut c_void) -> i32;
    fn GdipCreateFromHDC(hdc: HDC, g: *mut Gp) -> i32;
    fn GdipCreateBitmapFromScan0(w: i32, h: i32, stride: i32, format: i32, scan0: *mut u8, bmp: *mut Gp) -> i32;
    fn GdipGetImageGraphicsContext(img: Gp, g: *mut Gp) -> i32;
    fn GdipDisposeImage(img: Gp) -> i32;
    fn GdipDeleteGraphics(g: Gp) -> i32;
    fn GdipSetSmoothingMode(g: Gp, mode: i32) -> i32;
    fn GdipSetTextRenderingHint(g: Gp, hint: i32) -> i32;
    fn GdipSetInterpolationMode(g: Gp, mode: i32) -> i32;
    fn GdipSetPixelOffsetMode(g: Gp, mode: i32) -> i32;
    fn GdipCreateSolidFill(color: u32, brush: *mut Gp) -> i32;
    fn GdipDeleteBrush(b: Gp) -> i32;
    fn GdipCreatePen1(color: u32, width: f32, unit: i32, pen: *mut Gp) -> i32;
    fn GdipDeletePen(p: Gp) -> i32;
    fn GdipSetPenStartCap(p: Gp, cap: i32) -> i32;
    fn GdipSetPenEndCap(p: Gp, cap: i32) -> i32;
    fn GdipDrawArc(g: Gp, pen: Gp, x: f32, y: f32, w: f32, h: f32, start: f32, sweep: f32) -> i32;
    fn GdipDrawEllipse(g: Gp, pen: Gp, x: f32, y: f32, w: f32, h: f32) -> i32;
    fn GdipDrawLine(g: Gp, pen: Gp, x1: f32, y1: f32, x2: f32, y2: f32) -> i32;
    fn GdipFillPath(g: Gp, brush: Gp, path: Gp) -> i32;
    fn GdipDrawPath(g: Gp, pen: Gp, path: Gp) -> i32;
    fn GdipCreatePath(mode: i32, path: *mut Gp) -> i32;
    fn GdipAddPathArc(path: Gp, x: f32, y: f32, w: f32, h: f32, start: f32, sweep: f32) -> i32;
    fn GdipClosePathFigure(path: Gp) -> i32;
    fn GdipDeletePath(path: Gp) -> i32;
    fn GdipFillPolygon(g: Gp, brush: Gp, pts: *const PointF, count: i32, mode: i32) -> i32;
    fn GdipDrawImageRectI(g: Gp, img: Gp, x: i32, y: i32, w: i32, h: i32) -> i32;
    fn GdipCreateFontFamilyFromName(name: *const u16, col: Gp, fam: *mut Gp) -> i32;
    fn GdipDeleteFontFamily(fam: Gp) -> i32;
    fn GdipCreateFont(fam: Gp, size: f32, style: i32, unit: i32, font: *mut Gp) -> i32;
    fn GdipDeleteFont(font: Gp) -> i32;
    fn GdipCreateStringFormat(attrs: i32, lang: u16, fmt: *mut Gp) -> i32;
    fn GdipDeleteStringFormat(fmt: Gp) -> i32;
    fn GdipSetStringFormatAlign(fmt: Gp, align: i32) -> i32;
    fn GdipSetStringFormatLineAlign(fmt: Gp, align: i32) -> i32;
    fn GdipDrawString(g: Gp, s: *const u16, len: i32, font: Gp, rect: *const RectF, fmt: Gp, brush: Gp) -> i32;
    fn GdipMeasureString(g: Gp, s: *const u16, len: i32, font: Gp, rect: *const RectF, fmt: Gp, bbox: *mut RectF, fitted: *mut i32, lines: *mut i32) -> i32;
}

const UNIT_PIXEL: i32 = 2;
const SMOOTH_AA: i32 = 4;
const TEXT_AA: i32 = 4;
const CAP_ROUND: i32 = 2;
const STYLE_BOLD: i32 = 1;
const PARGB: i32 = 0x000E_200B;

fn argb(r: u8, g: u8, b: u8, a: u8) -> u32 {
    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

struct Gdi {
    g: Gp,
    fmt_center: Gp,
    fam: Gp,
}

impl Gdi {
    unsafe fn attach(g: Gp) -> Gdi {
        GdipSetSmoothingMode(g, SMOOTH_AA);
        GdipSetTextRenderingHint(g, TEXT_AA);
        GdipSetInterpolationMode(g, 7);
        GdipSetPixelOffsetMode(g, 2);
        let mut fmt: Gp = std::ptr::null_mut();
        GdipCreateStringFormat(0, 0, &mut fmt);
        GdipSetStringFormatAlign(fmt, 1);
        GdipSetStringFormatLineAlign(fmt, 1);
        let name: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
        let mut fam: Gp = std::ptr::null_mut();
        GdipCreateFontFamilyFromName(name.as_ptr(), std::ptr::null_mut(), &mut fam);
        Gdi {
            g,
            fmt_center: fmt,
            fam,
        }
    }
    unsafe fn font(&self, size: f32, bold: bool) -> Gp {
        let mut f: Gp = std::ptr::null_mut();
        GdipCreateFont(self.fam, size, if bold { STYLE_BOLD } else { 0 }, UNIT_PIXEL, &mut f);
        f
    }
    unsafe fn fill_round(&self, x: f32, y: f32, w: f32, h: f32, r: f32, color: u32) {
        let mut path: Gp = std::ptr::null_mut();
        if GdipCreatePath(0, &mut path) != 0 {
            return;
        }
        let d = r * 2.0;
        GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
        GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
        GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
        GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
        let mut b: Gp = std::ptr::null_mut();
        GdipCreateSolidFill(color, &mut b);
        GdipFillPath(self.g, b, path);
        GdipDeleteBrush(b);
        GdipDeletePath(path);
    }
    unsafe fn stroke_round(&self, x: f32, y: f32, w: f32, h: f32, r: f32, color: u32, width: f32) {
        let mut path: Gp = std::ptr::null_mut();
        if GdipCreatePath(0, &mut path) != 0 {
            return;
        }
        let d = r * 2.0;
        GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
        GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
        GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
        GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
        let mut p: Gp = std::ptr::null_mut();
        GdipCreatePen1(color, width, UNIT_PIXEL, &mut p);
        GdipDrawPath(self.g, p, path);
        GdipDeletePen(p);
        GdipDeletePath(path);
    }
    /// Кольцо как в прототипе: r=9.2, stroke 2.4, скруглённые концы, остаток — дуга от 12 часов.
    unsafe fn ring(&self, cx: f32, cy: f32, scale: f32, remaining: f32, color: u32) {
        let r = 9.2 * scale;
        let stroke = 2.4 * scale;
        let mut tp: Gp = std::ptr::null_mut();
        GdipCreatePen1(argb(255, 255, 255, 36), stroke, UNIT_PIXEL, &mut tp);
        GdipDrawEllipse(self.g, tp, cx - r, cy - r, r * 2.0, r * 2.0);
        GdipDeletePen(tp);
        if remaining > 0.3 {
            let mut ap: Gp = std::ptr::null_mut();
            GdipCreatePen1(color, stroke, UNIT_PIXEL, &mut ap);
            GdipSetPenStartCap(ap, CAP_ROUND);
            GdipSetPenEndCap(ap, CAP_ROUND);
            let sweep = (360.0 * (remaining / 100.0)).min(359.9);
            GdipDrawArc(self.g, ap, cx - r, cy - r, r * 2.0, r * 2.0, -90.0, sweep);
            GdipDeletePen(ap);
        }
    }
    /// Текст, отцентрированный по фактическому контуру глифов (bbox), а не по строке шрифта:
    /// так «W», «M», «5h» и кириллица оказываются ровно в центре кольца.
    unsafe fn text_centered(&self, s: &str, font: Gp, color: u32, cx: f32, cy: f32, box_size: f32) {
        let u: Vec<u16> = s.encode_utf16().collect();
        let mut rect = RectF {
            x: cx - box_size / 2.0,
            y: cy - box_size / 2.0,
            w: box_size,
            h: box_size,
        };
        let mut bbox = RectF { x: 0.0, y: 0.0, w: 0.0, h: 0.0 };
        let mut fitted: i32 = 0;
        let mut lines: i32 = 0;
        if GdipMeasureString(
            self.g,
            u.as_ptr(),
            u.len() as i32,
            font,
            &rect,
            self.fmt_center,
            &mut bbox,
            &mut fitted,
            &mut lines,
        ) == 0
            && bbox.w > 0.01
            && bbox.h > 0.01
        {
            rect.x += cx - (bbox.x + bbox.w / 2.0);
            rect.y += cy - (bbox.y + bbox.h / 2.0);
        }
        let mut b: Gp = std::ptr::null_mut();
        GdipCreateSolidFill(color, &mut b);
        GdipDrawString(self.g, u.as_ptr(), u.len() as i32, font, &rect, self.fmt_center, b);
        GdipDeleteBrush(b);
    }
    unsafe fn text_in(&self, s: &str, font: Gp, color: u32, x: f32, y: f32, w: f32, h: f32) {
        let u: Vec<u16> = s.encode_utf16().collect();
        let mut b: Gp = std::ptr::null_mut();
        GdipCreateSolidFill(color, &mut b);
        let rc = RectF { x, y, w, h };
        GdipDrawString(self.g, u.as_ptr(), u.len() as i32, font, &rc, self.fmt_center, b);
        GdipDeleteBrush(b);
    }
    unsafe fn logo(&self, id: &str, cx: f32, cy: f32, size: f32) -> bool {
        let data: &[u8] = match id {
            "claude" => include_bytes!("../assets/logos/raster/claude.bgra"),
            "openai" => include_bytes!("../assets/logos/raster/openai.bgra"),
            "gemini" => include_bytes!("../assets/logos/raster/gemini.bgra"),
            "deepseek" => include_bytes!("../assets/logos/raster/deepseek.bgra"),
            "kimi" => include_bytes!("../assets/logos/raster/kimi.bgra"),
            "glm" => include_bytes!("../assets/logos/raster/glm.bgra"),
            "minimax" => include_bytes!("../assets/logos/raster/minimax.bgra"),
            "xai" => include_bytes!("../assets/logos/raster/xai.bgra"),
            "mistral" => include_bytes!("../assets/logos/raster/mistral.bgra"),
            "meta" => include_bytes!("../assets/logos/raster/meta.bgra"),
            "nvidia" => include_bytes!("../assets/logos/raster/nvidia.bgra"),
            "stepfun" => include_bytes!("../assets/logos/raster/stepfun.bgra"),
            "longcat" => include_bytes!("../assets/logos/raster/longcat.bgra"),
            "xiaomi" => include_bytes!("../assets/logos/raster/xiaomi.bgra"),
            _ => return false,
        };
        let mut bmp: Gp = std::ptr::null_mut();
        if GdipCreateBitmapFromScan0(64, 64, 256, PARGB, data.as_ptr() as *mut u8, &mut bmp) != 0 || bmp.is_null() {
            return false;
        }
        let s = size.round() as i32;
        GdipDrawImageRectI(self.g, bmp, (cx - size / 2.0).round() as i32, (cy - size / 2.0).round() as i32, s, s);
        GdipDisposeImage(bmp);
        true
    }
    unsafe fn spark(&self, cx: f32, cy: f32, r: f32, color: u32) {
        let ri = r * 0.34;
        let pts = [
            PointF { x: cx, y: cy - r },
            PointF { x: cx + ri, y: cy - ri },
            PointF { x: cx + r, y: cy },
            PointF { x: cx + ri, y: cy + ri },
            PointF { x: cx, y: cy + r },
            PointF { x: cx - ri, y: cy + ri },
            PointF { x: cx - r, y: cy },
            PointF { x: cx - ri, y: cy - ri },
        ];
        let mut b: Gp = std::ptr::null_mut();
        GdipCreateSolidFill(color, &mut b);
        GdipFillPolygon(self.g, b, pts.as_ptr(), pts.len() as i32, 0);
        GdipDeleteBrush(b);
    }
}

impl Drop for Gdi {
    fn drop(&mut self) {
        unsafe {
            if !self.fmt_center.is_null() {
                GdipDeleteStringFormat(self.fmt_center);
            }
            if !self.fam.is_null() {
                GdipDeleteFontFamily(self.fam);
            }
            if !self.g.is_null() {
                GdipDeleteGraphics(self.g);
            }
        }
    }
}

// ---------------------------------------------------------------- анимации

#[derive(Clone, Copy)]
struct Anim {
    from: f32,
    to: f32,
    t0: Instant,
    dur: f32, // ms
}

impl Anim {
    fn new(v: f32) -> Self {
        Anim {
            from: v,
            to: v,
            t0: Instant::now(),
            dur: 0.0,
        }
    }
    fn val(&self, now: Instant) -> f32 {
        if self.dur <= 0.0 {
            return self.to;
        }
        let p = ((now.duration_since(self.t0).as_secs_f32() * 1000.0) / self.dur).clamp(0.0, 1.0);
        let e = 1.0 - (1.0 - p).powi(3); // ease-out cubic, как cubic-bezier(.2,.9,.22,1)
        self.from + (self.to - self.from) * e
    }
    fn set(&mut self, to: f32, now: Instant, dur_ms: u64) {
        let cur = self.val(now);
        if (cur - to).abs() < 0.05 {
            return;
        }
        self.from = cur;
        self.to = to;
        self.t0 = now;
        self.dur = dur_ms as f32;
    }
    fn busy(&self, now: Instant) -> bool {
        self.dur > 0.0 && now.duration_since(self.t0).as_secs_f32() * 1000.0 < self.dur
    }
}

struct PodState {
    scale: f32,
    rings: [Anim; 3],
    hover: Anim,
    model: Anim,
    hovered: bool,
    ring_colors: [u32; 3],
    logo: String,
    count: usize,
    color: u32,
    last_key: Option<u64>,
}

struct Targets {
    rings: [f32; 3],
    colors: [u32; 3],
    logo: String,
    count: usize,
    color: u32,
    show_model: bool,
}

fn parse_hex(s: &str) -> (u8, u8, u8) {
    let h = s.trim_start_matches('#');
    if h.len() >= 6 {
        let r = u8::from_str_radix(&h[0..2], 16).unwrap_or(0x57);
        let g = u8::from_str_radix(&h[2..4], 16).unwrap_or(0xc7);
        let b = u8::from_str_radix(&h[4..6], 16).unwrap_or(0xff);
        (r, g, b)
    } else {
        (0x57, 0xc7, 0xff)
    }
}

fn color_for_remaining(remaining: f32) -> u32 {
    if remaining <= 20.0 {
        argb(0xf0, 0x71, 0x67, 255)
    } else if remaining <= 45.0 {
        argb(0xf4, 0xb9, 0x5a, 255)
    } else {
        argb(0x5d, 0xd6, 0xa0, 255)
    }
}

fn read_targets() -> Targets {
    let mut t = Targets {
        rings: [0.0; 3],
        colors: [argb(0x8b, 0x8f, 0x98, 255); 3],
        logo: String::new(),
        count: 0,
        color: argb(0x57, 0xc7, 0xff, 255),
        show_model: true,
    };
    if let Some(snap) = SNAP.get() {
        if let Ok(snap) = snap.lock() {
            t.show_model = !snap.hide_model;
            let models = snap.local.as_ref().map(|l| l.models.clone()).unwrap_or_default();
            t.count = models.len();
            if let Some(m) = models.first() {
                if let Some(c) = m.get("color").and_then(Value::as_str) {
                    let (r, g, b) = parse_hex(c);
                    t.color = argb(r, g, b, 255);
                }
                if let Some(l) = m.get("logo").and_then(Value::as_str) {
                    t.logo = l.to_string();
                }
            }
            if let Some(u) = snap.usage.as_ref() {
                let keys = ["5h", "week", "month"];
                for (i, k) in keys.iter().enumerate() {
                    let w = &u.windows[*k];
                    let used = w.get("used").and_then(Value::as_f64).unwrap_or(0.0);
                    let limit = w.get("limit").and_then(Value::as_f64).unwrap_or(0.0);
                    let pct_used = w.get("pctUsed").and_then(Value::as_f64).unwrap_or(0.0);
                    let remaining = if limit > 0.0 {
                        ((1.0 - used / limit) * 100.0).clamp(0.0, 100.0) as f32
                    } else {
                        (100.0 - pct_used).clamp(0.0, 100.0) as f32
                    };
                    t.rings[i] = remaining;
                    t.colors[i] = color_for_remaining(remaining);
                }
            }
        }
    }
    t
}

unsafe fn apply_targets(hwnd: HWND) {
    let now = Instant::now();
    let t = read_targets();
    let mut guard = match STATE.lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    if let Some(st) = guard.as_mut() {
        for i in 0..3 {
            st.rings[i].set(t.rings[i], now, 700);
            st.ring_colors[i] = t.colors[i];
        }
        st.model.set(if t.show_model { 1.0 } else { 0.0 }, now, 300);
        st.logo = t.logo;
        st.count = t.count;
        st.color = t.color;
    }
    drop(guard);
    paint(hwnd);
}

// ---------------------------------------------------------------- отрисовка

fn find_taskbar() -> Option<(HWND, RECT, RECT)> {
    unsafe {
        let cls: Vec<u16> = "Shell_TrayWnd\0".encode_utf16().collect();
        let tb = FindWindowW(cls.as_ptr(), std::ptr::null());
        if tb.is_null() {
            return None;
        }
        let mut tbr: RECT = std::mem::zeroed();
        if GetWindowRect(tb, &mut tbr) == 0 {
            return None;
        }
        let tray_cls: Vec<u16> = "TrayNotifyWnd\0".encode_utf16().collect();
        let tray = FindWindowExW(tb, std::ptr::null_mut(), tray_cls.as_ptr(), std::ptr::null());
        let mut tr = tbr;
        if !tray.is_null() {
            let mut r2: RECT = std::mem::zeroed();
            if GetWindowRect(tray, &mut r2) != 0 {
                tr = r2;
            }
        }
        Some((tb, tbr, tr))
    }
}

unsafe fn work_rect() -> RECT {
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        &mut rc as *mut RECT as *mut c_void,
        0,
    );
    rc
}

unsafe fn paint(hwnd: HWND) {
    let now = Instant::now();
    let mut guard = match STATE.lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    let st = match guard.as_mut() {
        Some(s) => s,
        None => return,
    };
    let scale = st.scale * UI_SCALE;

    // ориентация панели задач: при вертикальной пилюля разворачивается вертикально (32 x H)
    let (vertical, tbr, tr) = match find_taskbar() {
        Some((_tb, tbr, tr)) => {
            let vertical = (tbr.bottom - tbr.top) > (tbr.right - tbr.left);
            (vertical, tbr, tr)
        }
        None => (false, work_rect(), work_rect()),
    };

    let model = st.model.val(now).clamp(0.0, 1.0);
    let (pw, ph) = if vertical {
        (
            (PILL_H * scale).round() as i32,
            ((W_MIN + MODEL_W * model) * scale).round().max(1.0) as i32,
        )
    } else {
        (
            ((W_MIN + MODEL_W * model) * scale).round().max(1.0) as i32,
            (PILL_H * scale).round() as i32,
        )
    };

    // позиция: над областью уведомлений
    let (x, y) = if tr.top == 0 && tr.left == 0 {
        let w = work_rect();
        (w.right - pw - 4, w.bottom - ph - 4)
    } else if vertical {
        // вертикальная панель задач: пилюля по центру колонки, над треем
        let tbw = tbr.right - tbr.left;
        let xx = tbr.left + (tbw - pw) / 2;
        let yy = (tr.top - ph - (8.0 * scale) as i32).max(tbr.top + 4);
        (xx, yy)
    } else {
        let tbw = tbr.right - tbr.left;
        let tbh = tbr.bottom - tbr.top;
        let tray_left = if tr.left > tbr.left && tr.left < tbr.right {
            tr.left
        } else {
            tbr.right - 240
        };
        let xx = tray_left - pw - (8.0 * scale) as i32;
        let yy = tbr.top + (tbh - ph) / 2;
        (xx, yy)
    };

    // Пока открыт трей-попап — виджет «заморожен»: не перерисовываем и не двигаем.
    let frozen = overflow_popup_visible();

    // hover-эффект отключён: виджет всегда выглядит одинаково
    st.hovered = false;
    let hover = 0.0f32;
    let rings_val: [f32; 3] = [st.rings[0].val(now), st.rings[1].val(now), st.rings[2].val(now)];
    let ring_cols = st.ring_colors;
    let logo = st.logo.clone();
    let count = st.count;
    let color = st.color;
    let busy = st.rings.iter().any(|a| a.busy(now)) || st.model.busy(now);

    // ключ состояния: если ничего не изменилось — не трогаем окно (никаких лишних обновлений)
    let mut key: u64 = 1469598103934665603;
    let mut mix = |v: u64| {
        key ^= v;
        key = key.wrapping_mul(1099511628211);
    };
    mix(pw as u64);
    mix(ph as u64);
    mix(x as u64);
    mix(y as u64);
    mix((model * 1000.0) as u64);
    mix((hover * 1000.0) as u64);
    mix(vertical as u64);
    for i in 0..3 {
        mix((rings_val[i] * 100.0) as u64);
        mix(ring_cols[i] as u64);
    }
    for b in logo.bytes() {
        mix(b as u64);
    }
    mix(count as u64);
    mix(color as u64);

    let skip = frozen || st.last_key == Some(key);
    if !skip {
        st.last_key = Some(key);
    }
    drop(guard);
    if skip {
        SetTimer(hwnd, 1, if busy && !frozen { 16 } else { 250 }, None);
        return;
    }

    // DIB 32bpp (premultiplied BGRA) под UpdateLayeredWindow
    let screen_dc = GetDC(std::ptr::null_mut());
    let mem_dc = CreateCompatibleDC(screen_dc);
    ReleaseDC(std::ptr::null_mut(), screen_dc);
    if mem_dc.is_null() {
        return;
    }
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = pw;
    bmi.bmiHeader.biHeight = -ph; // top-down
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    let mut bits: *mut c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
    if dib.is_null() || bits.is_null() {
        DeleteDC(mem_dc);
        return;
    }
    let old = SelectObject(mem_dc, dib);

    let mut bmp: Gp = std::ptr::null_mut();
    if GdipCreateBitmapFromScan0(pw, ph, pw * 4, PARGB, bits as *mut u8, &mut bmp) == 0 && !bmp.is_null() {
        let mut g: Gp = std::ptr::null_mut();
        if GdipGetImageGraphicsContext(bmp, &mut g) == 0 && !g.is_null() {
            let d = Gdi::attach(g);
            let s = scale;
            let wf = pw as f32;
            let hf = ph as f32;

            // Фон прозрачный (как .tray-pill в покое): невидимая alpha=1 область для кликов.
            // Hover-подсветка убрана — виджет не меняется при наведении.
            d.fill_round(0.5 * s, 0.5 * s, wf - s, hf - s, 5.0 * s, argb(0, 0, 0, 1));
            let _ = hover;

            // подписи колец: одиночные буквы (Н/М/W/M) чуть крупнее остальных, но без перебора
            let f_label = d.font(8.6 * s, true);
            let f_label_single = d.font(8.7 * s, true);
            let f_count = d.font(12.0 * s, true);
            let f_count_h = d.font(11.5 * s, true);

            // бейдж модели
            let (bcx, bcy) = if vertical {
                (16.0 * s, (5.0 + BADGE / 2.0) * s)
            } else {
                ((PAD_L + BADGE / 2.0) * s, (BADGE_Y + BADGE / 2.0) * s)
            };
            if model > 0.03 {
                let fa = (model * 255.0).clamp(0.0, 255.0) as u8;
                let bs = BADGE * s * (0.72 + 0.28 * model);
                d.fill_round(bcx - bs / 2.0, bcy - bs / 2.0, bs, bs, 6.0 * s, argb(0x2e, 0x30, 0x35, fa));
                d.stroke_round(
                    bcx - bs / 2.0,
                    bcy - bs / 2.0,
                    bs,
                    bs,
                    6.0 * s,
                    argb(255, 255, 255, (36.0 * model) as u8),
                    1.0 * s,
                );
                if count == 1 {
                    // логотип 15px по центру бейджа (как .tray-mlogo svg 15px)
                    if !d.logo(&logo, bcx, bcy, 15.0 * s * (0.8 + 0.2 * model)) {
                        d.spark(bcx, bcy, 6.2 * s, color);
                    }
                } else if count > 1 {
                    let txt = count.to_string();
                    let wbox = BADGE * s;
                    d.text_in(
                        &txt,
                        if model > 0.6 { f_count } else { f_count_h },
                        argb(0xf1, 0xf2, 0xf4, fa),
                        bcx - wbox / 2.0,
                        bcy - wbox / 2.0,
                        wbox,
                        wbox,
                    );
                } else {
                    d.spark(bcx, bcy, 6.2 * s, argb(0x8b, 0x8f, 0x98, fa));
                }
            }

            // разделитель 1x16 (горизонтальный при вертикальной панели задач)
            if model > 0.05 {
                let mut p: Gp = std::ptr::null_mut();
                GdipCreatePen1(argb(255, 255, 255, (36.0 * model) as u8), 1.0 * s, UNIT_PIXEL, &mut p);
                if vertical {
                    let sy = (5.0 + BADGE + GAP + 0.5) * s;
                    GdipDrawLine(d.g, p, 8.0 * s, sy, 24.0 * s, sy);
                } else {
                    let sx = (PAD_L + BADGE + GAP + SEP_W / 2.0) * s;
                    let cy = PILL_H / 2.0 * s;
                    GdipDrawLine(d.g, p, sx, cy - 8.0 * s, sx, cy + 8.0 * s);
                }
                GdipDeletePen(p);
            }

            // три кольца 5ч / 7д / 30д (сдвигаются при скрытии модели)
            let labels: [&str; 3] = if crate::data::ui_lang() == "ru" {
                ["5ч", "Н", "М"]
            } else {
                ["5h", "W", "M"]
            };
            for i in 0..3 {
                let (cx, cy) = if vertical {
                    (
                        16.0 * s,
                        (5.0 + MODEL_W * model + RING / 2.0 + i as f32 * (RING + RING_GAP)) * s,
                    )
                } else {
                    (
                        (PAD_L + MODEL_W * model + RING / 2.0 + i as f32 * (RING + RING_GAP)) * s,
                        PILL_H / 2.0 * s,
                    )
                };
                d.ring(cx, cy, s, rings_val[i], ring_cols[i]);
                let single = labels[i].chars().count() == 1;
                d.text_centered(
                    labels[i],
                    if single { f_label_single } else { f_label },
                    argb(0xb6, 0xb9, 0xc0, 255),
                    cx,
                    cy,
                    40.0 * s,
                );
            }

            GdipDeleteFont(f_label);
            GdipDeleteFont(f_label_single);
            GdipDeleteFont(f_count);
            GdipDeleteFont(f_count_h);
            // g удаляется через drop Gdi? Gdi не владеет g — удаляем явно
            drop(d);
        }
        GdipDisposeImage(bmp);
    }

    // UpdateLayeredWindow: позиция + размер + пиксели с альфой
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    // Виджет — дочернее окно панели задач: координаты для UpdateLayeredWindow
    // задаются относительно клиентской области родителя.
    let mut dst = POINT { x, y };
    let parent = GetParent(hwnd);
    if !parent.is_null() {
        MapWindowPoints(std::ptr::null_mut(), parent, &mut dst, 1);
    }
    let size = SIZE { cx: pw, cy: ph };
    let src = POINT { x: 0, y: 0 };
    let ok = UpdateLayeredWindow(hwnd, std::ptr::null_mut(), &dst, &size, mem_dc, &src, 0, &blend, ULW_ALPHA);

    SelectObject(mem_dc, old);
    DeleteObject(dib);
    DeleteDC(mem_dc);

    if ok != 0 && IsWindowVisible(hwnd) == 0 {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    // таймер: 16 мс пока идут анимации, иначе 250 мс (housekeeping)
    SetTimer(hwnd, 1, if busy { 16 } else { 250 }, None);
}

// ---------------------------------------------------------------- поверх панели задач

/// Делает панель задач владельцем виджета: owned-окно всегда остаётся выше владельца,
/// поэтому активация taskbar при клике по стрелке трея не перекрывает виджет даже на кадр.
unsafe fn ensure_taskbar_owner(hwnd: HWND) {
    let cls: Vec<u16> = "Shell_TrayWnd\0".encode_utf16().collect();
    let tb = FindWindowW(cls.as_ptr(), std::ptr::null());
    if tb.is_null() {
        return;
    }
    let owner = GetWindow(hwnd, GW_OWNER);
    if owner != tb {
        SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, tb as isize);
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

unsafe fn overflow_popup_visible() -> bool {
    let cls: Vec<u16> = "NotifyIconOverflowWindow\0".encode_utf16().collect();
    let h = FindWindowW(cls.as_ptr(), std::ptr::null());
    !h.is_null() && IsWindowVisible(h) != 0
}

unsafe fn ensure_on_top(hwnd: HWND) {
    if IsWindowVisible(hwnd) == 0 {
        return;
    }
    let mut r: RECT = std::mem::zeroed();
    if GetWindowRect(hwnd, &mut r) == 0 {
        return;
    }
    let center = POINT {
        x: (r.left + r.right) / 2,
        y: (r.top + r.bottom) / 2,
    };
    let under = WindowFromPoint(center);
    if under == hwnd {
        return;
    }
    let mut covered_by_tray_popup = false;
    let mut cur = under;
    for _ in 0..4 {
        if cur.is_null() {
            break;
        }
        let mut sb = [0u16; 96];
        let n = GetClassNameW(cur, sb.as_mut_ptr(), sb.len() as i32);
        if n > 0 {
            let cls = String::from_utf16_lossy(&sb[..n as usize]);
            if cls.contains("NotifyIconOverflow")
                || cls.contains("XamlExplorerHostIsland")
                || cls.contains("Windows.UI.Core.CoreWindow")
                || cls.contains("ForegroundStaging")
            {
                covered_by_tray_popup = true;
                break;
            }
        }
        cur = GetAncestor(cur, GA_ROOT);
    }
    if !covered_by_tray_popup {
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

unsafe extern "system" fn on_foreground(
    _hook: *mut c_void,
    _event: u32,
    _hwnd: HWND,
    _id_obj: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    let pod = POD_HWND.load(Ordering::Relaxed) as HWND;
    if !pod.is_null() {
        ensure_taskbar_owner(pod);
        ensure_on_top(pod);
    }
}

// ---------------------------------------------------------------- окно и сообщения

unsafe fn context_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let ru = crate::data::ui_lang() == "ru";
    let s1: Vec<u16> = (if ru { "Открыть / скрыть\0" } else { "Open / hide\0" }).encode_utf16().collect();
    let s2: Vec<u16> = (if ru { "Обновить\0" } else { "Refresh\0" }).encode_utf16().collect();
    let s3: Vec<u16> = (if ru { "Выход\0" } else { "Exit\0" }).encode_utf16().collect();
    AppendMenuW(menu, MF_STRING, 1, s1.as_ptr());
    AppendMenuW(menu, MF_STRING, 2, s2.as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    AppendMenuW(menu, MF_STRING, 3, s3.as_ptr());
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_TOPALIGN | TPM_LEFTALIGN,
        pt.x,
        pt.y,
        0,
        hwnd,
        std::ptr::null(),
    );
    DestroyMenu(menu);
    send_event(match cmd {
        1 => UserEvent::Toggle,
        2 => UserEvent::Refresh,
        3 => UserEvent::Quit,
        _ => return,
    });
}

fn send_event(ev: UserEvent) {
    if let Some(p) = PROXY.get() {
        if let Ok(p) = p.lock() {
            let _ = p.send_event(ev);
        }
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            // для layered-окна отрисовка идёт через UpdateLayeredWindow
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            BeginPaint(hwnd, &mut ps);
            EndPaint(hwnd, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_APP_INVALIDATE => {
            apply_targets(hwnd);
            0
        }
        WM_TIMER => {
            paint(hwnd);
            // остаёмся верхним среди дочерних окон панели задач (как часы/язык/иконки)
            SetWindowPos(
                hwnd,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            0
        }
        WM_MOUSEMOVE => {
            paint(hwnd);
            0
        }
        WM_SETCURSOR => {
            let cur = LoadCursorW(std::ptr::null_mut(), IDC_HAND);
            SetCursor(cur);
            1
        }
        WM_LBUTTONUP => {
            send_event(UserEvent::Toggle);
            0
        }
        WM_RBUTTONUP => {
            context_menu(hwnd);
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, 1);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

pub fn init(snap: Arc<Mutex<Snap>>, proxy: EventLoopProxy<UserEvent>) {
    let _ = SNAP.set(snap);
    let _ = PROXY.set(Mutex::new(proxy));
}

/// Центр виджета на экране (физические пиксели) — точка, в которую сворачивается/из которой растёт панель.
pub fn center() -> Option<(i32, i32)> {
    let h = POD_HWND.load(Ordering::Relaxed) as HWND;
    if h.is_null() {
        return None;
    }
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        if GetWindowRect(h, &mut r) == 0 {
            return None;
        }
        Some(((r.left + r.right) / 2, (r.top + r.bottom) / 2))
    }
}

pub fn invalidate() {
    let h = POD_HWND.load(Ordering::Relaxed) as HWND;
    if !h.is_null() {
        unsafe {
            // потокобезопасно: WM_APP+1 обработается в UI-потоке
            PostMessageW(h, WM_APP_INVALIDATE, 0, 0);
        }
    }
}

/// Сторож: если панель задач/explorer перезапустились, дочернее окно уничтожается —
/// пересоздаём виджет в новой панели задач.
pub fn heartbeat() {
    let h = POD_HWND.load(Ordering::Relaxed) as HWND;
    unsafe {
        if h.is_null() || IsWindow(h) == 0 {
            let tb_cls: Vec<u16> = "Shell_TrayWnd\0".encode_utf16().collect();
            if !FindWindowW(tb_cls.as_ptr(), std::ptr::null()).is_null() {
                start();
            }
        }
    }
}

static GP_ONCE: OnceLock<()> = OnceLock::new();

pub fn start() {
    unsafe {
        let existing = POD_HWND.load(Ordering::Relaxed) as HWND;
        if !existing.is_null() && IsWindow(existing) != 0 {
            return;
        }
        if GP_ONCE.get().is_none() {
            let mut token: usize = 0;
            let input = GdiplusStartupInput {
                version: 1,
                debug_callback: std::ptr::null_mut(),
                suppress_bg: 0,
                suppress_codecs: 0,
            };
            if GdiplusStartup(&mut token, &input, std::ptr::null_mut()) != 0 {
                crate::data::log("pod: GdiplusStartup failed");
                return;
            }
            let _ = GP_ONCE.set(());
        }

        // масштаб DPI
        let sdc = GetDC(std::ptr::null_mut());
        let dpi = GetDeviceCaps(sdc, LOGPIXELSX as i32) as f32;
        ReleaseDC(std::ptr::null_mut(), sdc);
        let scale = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };

        // начальное состояние = цели
        let t = read_targets();
        let mut rings = [Anim::new(0.0); 3];
        for i in 0..3 {
            rings[i] = Anim::new(t.rings[i]);
        }
        let st = PodState {
            scale,
            rings,
            hover: Anim::new(0.0),
            model: Anim::new(if t.show_model { 1.0 } else { 0.0 }),
            hovered: false,
            ring_colors: t.colors,
            logo: t.logo,
            count: t.count,
            color: t.color,
            last_key: None,
        };
        if let Ok(mut g) = STATE.lock() {
            *g = Some(st);
        }

        let hinst = GetModuleHandleW(std::ptr::null());
        let cls_name: Vec<u16> = "OpenCodeLimitsPod\0".encode_utf16().collect();
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: std::ptr::null_mut(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_HAND),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: cls_name.as_ptr(),
        };
        RegisterClassW(&wc);

        // родитель — панель задач: как часы/язык/закреплённые иконки, виджет является
        // дочерним окном Shell_TrayWnd и не может быть перекрыт самой панелью задач
        let tb_cls: Vec<u16> = "Shell_TrayWnd\0".encode_utf16().collect();
        let tb = FindWindowW(tb_cls.as_ptr(), std::ptr::null());
        if tb.is_null() {
            return;
        }

        let title: Vec<u16> = "OpenCode · лимиты\0".encode_utf16().collect();
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            cls_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            (W_FULL * scale).round() as i32,
            (PILL_H * scale).round() as i32,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            let err = windows_sys::Win32::Foundation::GetLastError();
            crate::data::log(&format!("pod: CreateWindowEx failed err={err}"));
            return;
        }
        // Делаем окно дочерним для панели задач (как часы/иконки): WS_CHILD + SetParent
        SetWindowLongPtrW(hwnd, GWL_STYLE, WS_CHILD as isize);
        let prev = SetParent(hwnd, tb);
        if GetParent(hwnd) != tb {
            let err = windows_sys::Win32::Foundation::GetLastError();
            crate::data::log(&format!("pod: SetParent failed err={err} prev={prev:?}"));
        }
        POD_HWND.store(hwnd as isize, Ordering::Relaxed);
        if let Ok(mut g) = STATE.lock() {
            if let Some(st) = g.as_mut() {
                st.last_key = None;
            }
        }
        paint(hwnd);
        SetWindowPos(
            hwnd,
            HWND_TOP,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        SetTimer(hwnd, 1, 250, None);
    }
}
