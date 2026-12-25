use rusqlite::{params, Connection, OpenFlags};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\Users\\Default"))
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join("AppData").join("Local"));
    let dir = base.join("dev.opencode.limits");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn log(msg: &str) {
    let line = format!(
        "{} {}\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
        msg
    );
    let path = data_dir().join("widget.log");
    if let Ok(meta) = fs::metadata(&path) {
        if meta.len() > 300_000 {
            let _ = fs::remove_file(&path);
        }
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

// ---------------------------------------------------------------- конфиг (config.json)

pub const DEFAULT_CRED_SQL: &str =
    "SELECT value FROM credential WHERE integration_id = 'opencode' AND active = 1 LIMIT 1";

/// The only endpoint allowed to receive the OpenCode OAuth token. Configurable
/// URLs (`status_url`, `fallback_usage_url`) are validated against this host,
/// HTTPS and the default port before a request is made.
const ALLOWED_API_HOST: &str = "opencode.ai";

fn endpoint_error() -> String {
    tr(
        "URL должен быть https://opencode.ai/... (только HTTPS, хост opencode.ai)",
        "URL must be https://opencode.ai/... (HTTPS and host opencode.ai only)",
    )
}

/// Validates a configured endpoint: https, host exactly `opencode.ai`, no userinfo,
/// no non-default port, no whitespace/control characters.
fn validate_api_endpoint(raw: &str) -> Result<(), String> {
    let url = raw.trim();
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(endpoint_error());
    }
    let rest = url
        .get(..8)
        .filter(|s| s.eq_ignore_ascii_case("https://"))
        .map(|_| &url[8..])
        .ok_or_else(endpoint_error)?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return Err(endpoint_error());
    }
    let host = match authority.rsplit_once(':') {
        Some((h, port)) if port == "443" => h,
        Some(_) => return Err(endpoint_error()),
        None => authority,
    };
    if !host.eq_ignore_ascii_case(ALLOWED_API_HOST) {
        return Err(endpoint_error());
    }
    Ok(())
}

/// Shortens a URL for logs/errors: keeps scheme://host/path, drops userinfo, query and fragment.
fn redact_url(raw: &str) -> String {
    let s = raw.trim();
    let (scheme, rest) = match s.find("://") {
        Some(i) => (&s[..i + 3], &s[i + 3..]),
        None => ("", s),
    };
    let end = rest.find(['?', '#', ' ', '\t', '\r', '\n']).unwrap_or(rest.len());
    let mut hp = &rest[..end];
    if let Some(at) = hp.find('@') {
        hp = &hp[at + 1..];
    }
    format!("{scheme}{hp}")
}

/// `credential_sql` from config.json may only be a single read-only SELECT/WITH query
/// (the database is opened read-only as well).
fn validate_credential_sql(sql: &str) -> Result<&str, String> {
    let s = sql.trim();
    let s = s.strip_suffix(';').map(str::trim_end).unwrap_or(s);
    let head = s.get(..s.len().min(6)).unwrap_or("").to_ascii_uppercase();
    if s.contains(';') || !(head.starts_with("SELECT") || head.starts_with("WITH")) {
        return Err(tr(
            "credential_sql: разрешён только один SELECT-запрос",
            "credential_sql: only a single SELECT query is allowed",
        )
        .to_string());
    }
    Ok(s)
}

#[derive(Clone)]
pub struct Config {
    /// Путь к opencode.db; "" — путь по умолчанию (%USERPROFILE%\.local\share\opencode\opencode.db)
    pub db_path: String,
    /// Эндпоинт лимитов (console API)
    pub status_url: String,
    /// Запасной эндпоинт (проценты, например https://opencode.ai/zen/go/v1/usage); "" — выключен
    pub fallback_usage_url: String,
    /// Имя заголовка с ID организации
    pub org_header: String,
    /// SQL для чтения credential (значение — JSON); "" — встроенный запрос
    pub credential_sql: String,
    /// Имя переменной окружения с готовым Bearer-токеном (вместо чтения из БД); "" — выключено
    pub access_token_env: String,
    /// Переопределения метаданных (если пусто — берутся из credential / окружения)
    pub org_id: String,
    pub org_name: String,
    pub email: String,
    /// Период опроса лимитов, сек (мин. 15)
    pub usage_poll_seconds: u64,
    /// Период опроса локальной активности, мс (мин. 300)
    pub activity_poll_ms: u64,
    /// Язык интерфейса: "" = авто (по языку Windows), "ru" или "en" (для теста)
    pub lang: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            db_path: String::new(),
            status_url: "https://opencode.ai/console/api/go/status".into(),
            fallback_usage_url: String::new(),
            org_header: "x-org-id".into(),
            credential_sql: String::new(),
            access_token_env: String::new(),
            org_id: String::new(),
            org_name: String::new(),
            email: String::new(),
            usage_poll_seconds: 60,
            activity_poll_ms: 1500,
            lang: String::new(),
        }
    }
}

/// Язык интерфейса: "ru" для русской Windows, иначе "en".
/// Порядок: переменная OC_LIMITS_LANG → config.json "lang" → язык интерфейса Windows.
pub fn ui_lang() -> &'static str {
    static LANG: OnceLock<&'static str> = OnceLock::new();
    *LANG.get_or_init(|| {
        if let Ok(v) = std::env::var("OC_LIMITS_LANG") {
            let l = v.trim().to_ascii_lowercase();
            if l.starts_with("ru") {
                return "ru";
            }
            if l.starts_with("en") {
                return "en";
            }
        }
        let c = cfg().lang.trim().to_ascii_lowercase();
        if c.starts_with("ru") {
            return "ru";
        }
        if c.starts_with("en") {
            return "en";
        }
        detect_windows_lang()
    })
}

/// Определяет язык интерфейса Windows: русский (любой ru-*) → "ru", любой другой → "en".
fn detect_windows_lang() -> &'static str {
    use windows_sys::Win32::Globalization::{
        GetUserDefaultUILanguage, GetUserPreferredUILanguages, MUI_LANGUAGE_NAME,
    };
    unsafe {
        // Предпочтительные языки интерфейса пользователя (список MUI, первый — основной)
        let mut num: u32 = 0;
        let mut size: u32 = 0;
        GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut num, std::ptr::null_mut(), &mut size);
        if size > 0 {
            let mut buf: Vec<u16> = vec![0; size as usize];
            if GetUserPreferredUILanguages(
                MUI_LANGUAGE_NAME,
                &mut num,
                buf.as_mut_ptr(),
                &mut size,
            ) != 0
            {
                let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                let first = String::from_utf16_lossy(&buf[..end]).to_ascii_lowercase();
                return if first.starts_with("ru") { "ru" } else { "en" };
            }
        }
        // Фолбэк: LANGID языка интерфейса пользователя; primary language id 0x19 = русский
        let langid = GetUserDefaultUILanguage();
        if (langid & 0x3FF) == 0x19 {
            "ru"
        } else {
            "en"
        }
    }
}

fn tr(ru: &str, en: &str) -> String {
    if ui_lang() == "ru" {
        ru.to_string()
    } else {
        en.to_string()
    }
}

static CONFIG: OnceLock<Config> = OnceLock::new();

pub fn cfg() -> &'static Config {
    CONFIG.get_or_init(Config::default)
}

fn config_candidates() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            v.push(dir.join("config.json"));
        }
    }
    let local = data_dir().join("config.json");
    if !v.contains(&local) {
        v.push(local);
    }
    v
}

fn cfg_str(v: &Value, key: &str, def: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_string(),
        _ => def.to_string(),
    }
}

fn cfg_from_value(v: &Value) -> Config {
    let d = Config::default();
    let num = |key: &str, def: u64, min: u64, max: u64| -> u64 {
        v.get(key)
            .and_then(Value::as_u64)
            .unwrap_or(def)
            .clamp(min, max)
    };
    Config {
        db_path: cfg_str(v, "db_path", &d.db_path),
        status_url: cfg_str(v, "status_url", &d.status_url),
        fallback_usage_url: match v.get("fallback_usage_url") {
            Some(Value::String(s)) => s.trim().to_string(),
            _ => String::new(),
        },
        org_header: cfg_str(v, "org_header", &d.org_header),
        credential_sql: match v.get("credential_sql") {
            Some(Value::String(s)) => s.trim().to_string(),
            _ => String::new(),
        },
        access_token_env: match v.get("access_token_env") {
            Some(Value::String(s)) => s.trim().to_string(),
            _ => String::new(),
        },
        org_id: match v.get("org_id") {
            Some(Value::String(s)) => s.trim().to_string(),
            _ => String::new(),
        },
        org_name: match v.get("org_name") {
            Some(Value::String(s)) => s.trim().to_string(),
            _ => String::new(),
        },
        email: match v.get("email") {
            Some(Value::String(s)) => s.trim().to_string(),
            _ => String::new(),
        },
        usage_poll_seconds: num("usage_poll_seconds", d.usage_poll_seconds, 15, 3600),
        activity_poll_ms: num("activity_poll_ms", d.activity_poll_ms, 300, 60_000),
        lang: match v.get("lang") {
            Some(Value::String(s)) => s.trim().to_ascii_lowercase(),
            _ => String::new(),
        },
    }
}

/// Читает config.json (рядом с exe, иначе в %LOCALAPPDATA%\dev.opencode.limits).
/// Если файла нет — создаёт его с настройками по умолчанию ОДИН раз.
/// Существующий файл никогда не перезаписывается: ваши правки сохраняются.
pub fn init_config() {
    let candidates = config_candidates();
    for p in &candidates {
        if p.exists() {
            match fs::read_to_string(p)
                .map_err(|e| e.to_string())
                // блокнот/PowerShell могут сохранить UTF-8 с BOM — срезаем его перед разбором
                .and_then(|s| serde_json::from_str::<Value>(s.trim_start_matches('\u{feff}')).map_err(|e| e.to_string()))
            {
                Ok(v) => {
                    let c = cfg_from_value(&v);
                    log(&format!("config loaded: {}", p.display()));
                    let _ = CONFIG.set(c);
                    return;
                }
                Err(e) => {
                    // битый JSON не перезаписываем — работаем на значениях по умолчанию, чтобы можно было починить вручную
                    log(&format!("config parse error ({}): {e}", p.display()));
                    let _ = CONFIG.set(Config::default());
                    return;
                }
            }
        }
    }
    let d = Config::default();
    let doc = json!({
        "_комментарий": "Файл создаётся один раз при первом запуске и больше не перезаписывается. Пустые строки = значения по умолчанию.",
        "db_path": d.db_path,
        "status_url": d.status_url,
        "fallback_usage_url": d.fallback_usage_url,
        "org_header": d.org_header,
        "credential_sql": d.credential_sql,
        "access_token_env": d.access_token_env,
        "org_id": d.org_id,
        "org_name": d.org_name,
        "email": d.email,
        "usage_poll_seconds": d.usage_poll_seconds,
        "activity_poll_ms": d.activity_poll_ms,
        "lang": d.lang
    });
    let text = serde_json::to_string_pretty(&doc).unwrap_or_default();
    for p in &candidates {
        match OpenOptions::new().write(true).create_new(true).open(p) {
            Ok(mut f) => {
                let _ = f.write_all(text.as_bytes());
                log(&format!("config created: {}", p.display()));
                break;
            }
            Err(_) => continue,
        }
    }
    let _ = CONFIG.set(d);
}

fn db_path() -> PathBuf {
    let custom = cfg().db_path.trim();
    if !custom.is_empty() {
        return PathBuf::from(custom);
    }
    home()
        .join(".local")
        .join("share")
        .join("opencode")
        .join("opencode.db")
}

fn open_db() -> Result<Connection, String> {
    let c = Connection::open_with_flags(
        db_path(),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("db open: {e}"))?;
    let _ = c.busy_timeout(Duration::from_millis(1500));
    Ok(c)
}

// ---------------------------------------------------------------- credential

pub struct Cred {
    pub access: String,
    pub org_id: String,
    pub email: String,
    pub org_name: String,
    pub expires: i64,
}

pub fn read_cred() -> Result<Cred, String> {
    let c = cfg();
    let pick = |over: &str, val: String| -> String {
        if over.trim().is_empty() {
            val
        } else {
            over.trim().to_string()
        }
    };

    // 1) Токен из переменной окружения (если задано access_token_env)
    if !c.access_token_env.is_empty() {
        if let Ok(tok) = std::env::var(&c.access_token_env) {
            if !tok.trim().is_empty() {
                return Ok(Cred {
                    access: tok.trim().to_string(),
                    org_id: c.org_id.trim().to_string(),
                    email: c.email.trim().to_string(),
                    org_name: pick(&c.org_name, "Personal".into()),
                    expires: 0,
                });
            }
        }
    }

    // 2) Токен из базы OpenCode (credential.value)
    let db = open_db()?;
    let sql = if c.credential_sql.trim().is_empty() {
        DEFAULT_CRED_SQL
    } else {
        validate_credential_sql(&c.credential_sql)?
    };
    let raw: String = db
        .query_row(sql, [], |r| r.get(0))
        .map_err(|e| format!("credential: {e}"))?;
    let v: Value = serde_json::from_str(&raw).map_err(|e| format!("credential json: {e}"))?;
    let access = v
        .get("access")
        .and_then(Value::as_str)
        .ok_or("credential: no access token")?
        .to_string();
    let expires = v.get("expires").and_then(Value::as_i64).unwrap_or(0);
    let meta = v.get("metadata").cloned().unwrap_or(Value::Null);
    let get = |key: &str| {
        meta.get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    Ok(Cred {
        access,
        org_id: pick(&c.org_id, get("orgID")),
        email: pick(&c.email, get("email")),
        org_name: pick(&c.org_name, get("orgName")),
        expires,
    })
}

// ---------------------------------------------------------------- usage api

fn parse_iso_ms(s: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|d| d.timestamp_millis())
        .unwrap_or(0)
}

fn micro_to_usd(v: &Value) -> f64 {
    let n = v
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .or_else(|| v.as_f64())
        .unwrap_or(0.0);
    n / 100_000_000.0
}

pub struct Usage {
    pub plan: String,
    pub windows: Value,
    pub cost_month: f64,
    pub fetched_at: i64,
}

fn meter(w: &Value) -> Value {
    let used = micro_to_usd(w.get("usedMicroCents").unwrap_or(&Value::Null));
    let limit = micro_to_usd(w.get("limitMicroCents").unwrap_or(&Value::Null));
    let pct = if limit > 0.0 { used / limit * 100.0 } else { 0.0 };
    // A window with zero paid usage has not started: free models do not spend Go
    // limits, so the server's meter window times (if already ticking) are hidden.
    let (starts_at, resets_at) = if used > 0.0 {
        (
            parse_iso_ms(w.get("startsAt").and_then(Value::as_str).unwrap_or("")),
            parse_iso_ms(w.get("resetsAt").and_then(Value::as_str).unwrap_or("")),
        )
    } else {
        (0, 0)
    };
    json!({
        "used": used,
        "limit": limit,
        "pctUsed": pct,
        "startsAt": starts_at,
        "resetsAt": resets_at,
    })
}

/// Запасной эндпоинт (например /zen/go/v1/usage): только проценты и время сброса, без сумм.
fn fetch_fallback_usage(url: &str, cred: &Cred) -> Result<Usage, String> {
    validate_api_endpoint(url)?;
    let mut req = ureq::get(url)
        .header("Authorization", &format!("Bearer {}", cred.access))
        .header("Accept", "application/json");
    if !cred.org_id.is_empty() && !cfg().org_header.is_empty() {
        req = req.header(cfg().org_header.as_str(), &cred.org_id);
    }
    let mut resp = req
        .config()
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(12)))
        .build()
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(code) => format!("fallback HTTP {code}"),
            other => format!("fallback {other}"),
        })?;
    let v: Value = resp
        .body_mut()
        .read_json()
        .map_err(|e| format!("{}: {e}", tr("fallback не JSON", "fallback is not JSON")))?;
    let u = v.get("usage").cloned().unwrap_or(Value::Null);
    let conv = |node: &Value, window_ms: i64| -> Value {
        let pct = node.get("percent").and_then(Value::as_f64).unwrap_or(0.0);
        let reset = parse_iso_ms(node.get("resetsAt").and_then(Value::as_str).unwrap_or(""));
        let start = if window_ms > 0 && reset > window_ms { reset - window_ms } else { 0 };
        // Zero usage = window has not started (free models do not spend limits).
        let (start, reset) = if pct > 0.0 { (start, reset) } else { (0, 0) };
        // limit=0 — сигнал фронтенду показывать проценты, а не деньги
        json!({
            "used": pct,
            "limit": 0.0,
            "pctUsed": pct,
            "startsAt": start,
            "resetsAt": reset,
        })
    };
    let five = conv(u.get("rolling").unwrap_or(&Value::Null), 5 * 3600 * 1000);
    let week = conv(u.get("weekly").unwrap_or(&Value::Null), 7 * 24 * 3600 * 1000);
    let month = conv(u.get("monthly").unwrap_or(&Value::Null), 0);
    Ok(Usage {
        plan: "Go".into(),
        windows: json!({ "5h": five, "week": week, "month": month }),
        cost_month: 0.0,
        fetched_at: now_ms(),
    })
}

fn fetch_primary(cred: &Cred) -> Result<Usage, String> {
    let c = cfg();
    validate_api_endpoint(&c.status_url)?;
    let mut req = ureq::get(c.status_url.as_str())
        .header("Authorization", &format!("Bearer {}", cred.access))
        .header("Accept", "application/json");
    if !cred.org_id.is_empty() && !c.org_header.is_empty() {
        req = req.header(c.org_header.as_str(), &cred.org_id);
    }
    let mut resp = req
        .config()
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(12)))
        .build()
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(code) => format!("HTTP {code}"),
            other => format!("{other}"),
        })?;
    let v: Value = resp
        .body_mut()
        .read_json()
        .map_err(|e| format!("{}: {e}", tr("ответ не JSON", "response is not JSON")))?;

    let meters = v
        .pointer("/access/meters")
        .cloned()
        .ok_or_else(|| tr("в ответе нет access.meters", "no access.meters in response"))?;
    let access_start = parse_iso_ms(
        v.pointer("/access/startsAt")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let mut five = meter(meters.get("fiveHour").unwrap_or(&Value::Null));
    let mut week = meter(meters.get("week").unwrap_or(&Value::Null));
    let mut month = meter(meters.get("month").unwrap_or(&Value::Null));
    // у месячного метра нет startsAt — начало периода берём из access.startsAt
    for m in [&mut five, &mut week, &mut month] {
        if m.get("startsAt").and_then(Value::as_i64).unwrap_or(0) == 0 && access_start > 0 {
            m["startsAt"] = json!(access_start);
        }
    }

    let product = v
        .get("product")
        .and_then(Value::as_str)
        .unwrap_or("go");
    let plan = match product {
        "go" => "Go".to_string(),
        "go-teams" | "teams" => "Go Teams".to_string(),
        "go-plus" => "Go Plus".to_string(),
        other => {
            let mut c = other.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => "Go".into(),
            }
        }
    };
    let cost_month = month.get("used").and_then(Value::as_f64).unwrap_or(0.0);

    Ok(Usage {
        plan,
        windows: json!({ "5h": five, "week": week, "month": month }),
        cost_month,
        fetched_at: now_ms(),
    })
}

pub fn fetch_usage(cred: &Cred) -> Result<Usage, String> {
    let c = cfg();
    if cred.expires > 0 && cred.expires < now_ms() {
        return Err(tr(
            "токен аккаунта истёк — войдите в OpenCode заново",
            "account token expired — sign in to OpenCode again",
        ));
    }
    if cred.org_id.is_empty() && c.fallback_usage_url.is_empty() {
        return Err(format!(
            "{} ({})",
            tr("в credential нет orgID", "no orgID in credential"),
            c.org_header
        ));
    }
    match fetch_primary(cred) {
        Ok(u) => Ok(u),
        Err(primary_err) => {
            if !c.fallback_usage_url.is_empty() {
                match fetch_fallback_usage(&c.fallback_usage_url, cred) {
                    Ok(u) => {
                        log(&format!(
                            "primary usage failed ({primary_err}); used fallback {}",
                            redact_url(&c.fallback_usage_url)
                        ));
                        Ok(u)
                    }
                    Err(fb_err) => Err(format!("{primary_err}; {fb_err}")),
                }
            } else {
                Err(primary_err)
            }
        }
    }
}

// ---------------------------------------------------------------- local activity

pub struct Local {
    pub hist: Vec<u32>,
    /// Средние за последний час (в минуту): запросы и токены.
    pub req_min: f32,
    pub tok_min: f64,
    pub req_peak: u32,
    pub tok_peak: f64,
    pub models: Vec<Value>,
    pub models_scope: String,
    pub sessions_today: u32,
    /// Start / reset of the 5-hour Go window derived from paid Go requests in the local DB
    /// (0 when there is no active paid window); free models do not start the timer.
    pub paid_5h_start: i64,
    pub paid_5h_resets: i64,
}

const FIVE_HOURS_MS: i64 = 5 * 3600 * 1000;

/// Derives the 5-hour window from paid Go requests (`opencode-go/*`, non-free):
/// the first paid request starts a 5-hour window; a paid request at/after
/// `window_start + 5h` starts the next window; messages inside a running window
/// do not move its start. Returns `(startsAt, resetsAt)` or `(0, 0)` if no paid
/// window is running at `now`.
fn paid_five_hour_window(timestamps: &[i64], now: i64) -> (i64, i64) {
    let mut start = 0i64;
    for &ts in timestamps {
        if start == 0 || ts - start >= FIVE_HOURS_MS {
            start = ts;
        }
    }
    if start > 0 && now >= start && now - start < FIVE_HOURS_MS {
        (start, start + FIVE_HOURS_MS)
    } else {
        (0, 0)
    }
}

fn tokens_total(data: &Value) -> u64 {
    let t = data.get("tokens");
    let n = |k: &str| {
        t.and_then(|t| t.get(k))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    n("input") + n("output") + n("reasoning")
}

fn model_key(data: &Value) -> Option<(String, String)> {
    let m = data.get("model")?;
    let id = m.get("id")?.as_str()?.to_string();
    let provider = m
        .get("providerID")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Some((provider, id))
}

fn provider_label(provider: &str) -> String {
    match provider {
        "opencode-go" => "OpenCode Go".into(),
        "opencode" => "OpenCode Zen".into(),
        "" => "OpenCode".into(),
        other => other.to_string(),
    }
}

fn logo_for(id: &str) -> &'static str {
    let l = id.to_ascii_lowercase();
    if l.contains("claude") || l.contains("anthropic") || l.contains("sonnet") || l.contains("opus") || l.contains("haiku") || l.contains("fable") {
        "claude"
    } else if l.contains("gpt") || l.contains("codex") || l.contains("openai") || l.contains("chatgpt") {
        "openai"
    } else if l.contains("gemini") || l.contains("google") || l.contains("gemma") {
        "gemini"
    } else if l.contains("deepseek") {
        "deepseek"
    } else if l.contains("kimi") || l.contains("moonshot") {
        "kimi"
    } else if l.contains("glm") || l.contains("zhipu") || l.contains("chatglm") {
        "glm"
    } else if l.contains("minimax") {
        "minimax"
    } else if l.contains("grok") || l.contains("xai") {
        "xai"
    } else if l.contains("mistral") || l.contains("codestral") || l.contains("devstral") || l.contains("magistral") {
        "mistral"
    } else if l.contains("llama") || l.contains("meta") {
        "meta"
    } else if l.contains("nemotron") || l.contains("nvidia") {
        "nvidia"
    } else if l.starts_with("step") || l.contains("stepfun") || l.contains("step-") {
        "stepfun"
    } else if l.contains("longcat") {
        "longcat"
    } else if l.contains("mimo") || l.contains("xiaomi") {
        "xiaomi"
    } else {
        "generic"
    }
}

fn color_for(id: &str) -> &'static str {
    match logo_for(id) {
        "claude" => "#D97757",
        "openai" => "#8FE3C0",
        "gemini" => "#7DB8FF",
        "deepseek" => "#6C8CFF",
        "kimi" => "#B39DFF",
        "glm" => "#6C9BFF",
        "minimax" => "#FF6B9D",
        "xai" => "#E8E8E8",
        "mistral" => "#FF8A3D",
        "meta" => "#4E9BFF",
        "nvidia" => "#76B900",
        "stepfun" => "#7DB8FF",
        "longcat" => "#FFB86B",
        "xiaomi" => "#FF7A45",
        _ => "#57c7ff",
    }
}

fn pretty_model(id: &str) -> String {
    id.split(['-', '_'])
        .filter(|s| !s.is_empty())
        .map(|w| match w.to_ascii_lowercase().as_str() {
            "gpt" => "GPT".to_string(),
            "deepseek" => "DeepSeek".to_string(),
            "qwen" => "Qwen".to_string(),
            "kimi" => "Kimi".to_string(),
            "claude" => "Claude".to_string(),
            "gemini" => "Gemini".to_string(),
            "glm" => "GLM".to_string(),
            "llama" => "Llama".to_string(),
            "mistral" => "Mistral".to_string(),
            "sonnet" => "Sonnet".to_string(),
            "opus" => "Opus".to_string(),
            "haiku" => "Haiku".to_string(),
            "flash" => "Flash".to_string(),
            "pro" => "Pro".to_string(),
            "mini" => "Mini".to_string(),
            "max" => "Max".to_string(),
            "lite" => "Lite".to_string(),
            "free" => "Free".to_string(),
            "codex" => "Codex".to_string(),
            "nano" => "Nano".to_string(),
            "air" => "Air".to_string(),
            "plus" => "Plus".to_string(),
            "turbo" => "Turbo".to_string(),
            "coder" => "Coder".to_string(),
            "chat" => "Chat".to_string(),
            "instruct" => "Instruct".to_string(),
            "reasoner" => "Reasoner".to_string(),
            "thinking" => "Thinking".to_string(),
            "preview" => "Preview".to_string(),
            "low" => "Low".to_string(),
            "medium" => "Medium".to_string(),
            "high" => "High".to_string(),
            _ => {
                let mut c = w.chars();
                match c.next() {
                    Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                    None => String::new(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn models_json(map: &HashMap<(String, String), u64>, scope: &str) -> Vec<Value> {
    let total: u64 = map.values().sum();
    let mut rows: Vec<(&(String, String), &u64)> = map.iter().collect();
    rows.sort_by(|a, b| b.1.cmp(a.1));
    rows.into_iter()
        .map(|((provider, id), tokens)| {
            let share = if total > 0 {
                ((*tokens as f64) * 100.0 / (total as f64)).round() as u32
            } else {
                0
            };
            json!({
                "id": id,
                "name": pretty_model(id),
                "provider": provider,
                "providerLabel": provider_label(provider),
                "logo": logo_for(id),
                "color": color_for(id),
                "share": share,
                "tokens": tokens,
                "scope": scope,
            })
        })
        .collect()
}

pub fn read_local() -> Result<Local, String> {
    let db = open_db()?;
    let now = now_ms();
    let cutoff = now - 60 * 60 * 1000;

    let mut hist = vec![0u32; 60];
    let mut tok_hist = vec![0u64; 60];
    let mut req_hour: u64 = 0;
    let mut tok_hour: u64 = 0;
    let mut model_map: HashMap<(String, String), u64> = HashMap::new();

    {
        let mut stmt = db
            .prepare_cached(
                "SELECT time_created, data FROM session_message
                 WHERE type = 'assistant' AND time_created > ?1 AND time_created <= ?2
                 ORDER BY time_created ASC",
            )
            .map_err(|e| format!("prepare messages: {e}"))?;
        let rows = stmt
            .query_map(params![cutoff, now], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|e| format!("query messages: {e}"))?;
        for row in rows.flatten() {
            let (ts, data_raw) = row;
            let data: Value = match serde_json::from_str(&data_raw) {
                Ok(v) => v,
                Err(_) => continue,
            };
            let age = now - ts;
            if age >= 0 && age < 60 * 60 * 1000 {
                // корзины по фиксированным календарным минутам (ts/60000), а не по скользящему now:
                // границы не «ездят» между опросами и пик не скачет
                let now_min = now / 60_000;
                let msg_min = ts / 60_000;
                let diff = now_min - msg_min;
                let idx = if (0..60).contains(&diff) {
                    (59 - diff) as usize
                } else {
                    0
                };
                hist[idx] += 1;
                let tk = tokens_total(&data);
                tok_hist[idx] += tk;
                req_hour += 1;
                tok_hour += tk;
            }
            if age >= 0 && age < 15 * 60_000 {
                if let Some(key) = model_key(&data) {
                    *model_map.entry(key).or_insert(0) += tokens_total(&data).max(1);
                }
            }
        }
    }

    // если за 15 минут активности не было — берём последние 24 часа, затем последние сообщения
    let mut models_scope = "15m".to_string();
    if model_map.is_empty() {
        for (since, scope) in [(now - 24 * 3600 * 1000, "24h"), (0, "recent")] {
            let mut stmt = db
                .prepare_cached(
                    "SELECT data FROM session_message
                     WHERE type = 'assistant' AND time_created > ?1
                     ORDER BY time_created DESC LIMIT 400",
                )
                .map_err(|e| format!("prepare fallback: {e}"))?;
            let rows = stmt
                .query_map(params![since], |r| r.get::<_, String>(0))
                .map_err(|e| format!("query fallback: {e}"))?;
            for raw in rows.flatten() {
                if let Ok(data) = serde_json::from_str::<Value>(&raw) {
                    if let Some(key) = model_key(&data) {
                        *model_map.entry(key).or_insert(0) += tokens_total(&data).max(1);
                    }
                }
            }
            if !model_map.is_empty() {
                models_scope = scope.to_string();
                break;
            }
        }
    }

    let midnight_ms = {
        use chrono::{Local, TimeZone};
        let now_local = Local::now();
        let mid = now_local.date_naive().and_hms_opt(0, 0, 0).unwrap();
        Local
            .from_local_datetime(&mid)
            .single()
            .map(|d| d.timestamp_millis())
            .unwrap_or(now - 24 * 3600 * 1000)
    };
    let sessions_today: u32 = db
        .query_row(
            "SELECT COUNT(*) FROM session_v2 WHERE time_updated >= ?1",
            params![midnight_ms],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0) as u32;

    // Темп за последний час: средние в минуту и пиковая минута в этом часе.
    let req_avg = req_hour as f32 / 60.0;
    let tok_avg = tok_hour as f64 / 60.0;
    let req_peak = hist.iter().copied().max().unwrap_or(0) as f32;
    let tok_peak = tok_hist.iter().copied().max().unwrap_or(0) as f64;

    // 5-часовое окно для таймера: только платные Go-модели (opencode-go/*, не *-free).
    // Free-модели и другие провайдеры не запускают таймер, но остаются в активности/моделях.
    let paid_5h = {
        let since = now - 24 * 3600 * 1000;
        let mut stmt = db
            .prepare_cached(
                "SELECT time_created FROM session_message
                 WHERE type = 'assistant' AND time_created > ?1 AND time_created <= ?2
                   AND json_valid(data)
                   AND lower(COALESCE(json_extract(data, '$.model.providerID'), '')) = 'opencode-go'
                   AND lower(COALESCE(json_extract(data, '$.model.id'), '')) NOT LIKE '%-free'
                 ORDER BY time_created ASC",
            )
            .map_err(|e| format!("prepare paid window: {e}"))?;
        let stamps: Vec<i64> = stmt
            .query_map(params![since, now], |r| r.get::<_, i64>(0))
            .map_err(|e| format!("query paid window: {e}"))?
            .flatten()
            .collect();
        paid_five_hour_window(&stamps, now)
    };

    Ok(Local {
        hist,
        req_min: req_avg,
        tok_min: tok_avg,
        req_peak: req_peak.max(1.0) as u32,
        tok_peak: tok_peak.max(1.0),
        models: models_json(&model_map, &models_scope),
        models_scope,
        sessions_today,
        paid_5h_start: paid_5h.0,
        paid_5h_resets: paid_5h.1,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_allowlist() {
        assert!(validate_api_endpoint("https://opencode.ai/console/api/go/status").is_ok());
        assert!(validate_api_endpoint("HTTPS://opencode.ai/zen/go/v1/usage").is_ok());
        assert!(validate_api_endpoint("https://opencode.ai:443/console/api/go/status").is_ok());
        for bad in [
            "https://evil.example/status",
            "http://opencode.ai/console/api/go/status",
            "https://opencode.ai.evil.example/status",
            "https://evil.example/opencode.ai",
            "https://user:pass@opencode.ai/status",
            "https://opencode.ai:8443/status",
            "https://opencode.ai@evil.example/status",
            "https://opencode.ai\\@evil.example/status",
            "file:///C:/x",
            "",
            "https://opencode.ai/status with space",
        ] {
            assert!(validate_api_endpoint(bad).is_err(), "must reject {bad}");
        }
    }

    #[test]
    fn url_redaction() {
        assert_eq!(
            redact_url("https://opencode.ai/zen/go/v1/usage?token=secret#frag"),
            "https://opencode.ai/zen/go/v1/usage"
        );
        assert_eq!(
            redact_url("https://user:pass@opencode.ai/path?x=1"),
            "https://opencode.ai/path"
        );
        assert_eq!(
            redact_url("https://opencode.ai/console/api/go/status"),
            "https://opencode.ai/console/api/go/status"
        );
    }

    #[test]
    fn unused_window_has_no_timer() {
        let empty = json!({
            "usedMicroCents": "0",
            "limitMicroCents": "1200000000",
            "startsAt": "2026-12-25T01:00:00.000Z",
            "resetsAt": "2026-12-25T05:00:00.000Z"
        });
        let m = meter(&empty);
        assert_eq!(m["used"].as_f64(), Some(0.0));
        assert_eq!(m["startsAt"].as_i64(), Some(0));
        assert_eq!(m["resetsAt"].as_i64(), Some(0));

        let used = json!({
            "usedMicroCents": "500000000",
            "limitMicroCents": "1200000000",
            "startsAt": "2026-12-25T01:00:00.000Z",
            "resetsAt": "2026-12-25T05:00:00.000Z"
        });
        let m = meter(&used);
        assert!(m["used"].as_f64().unwrap() > 0.0);
        assert!(m["startsAt"].as_i64().unwrap() > 0);
        assert!(m["resetsAt"].as_i64().unwrap() > 0);
    }

    #[test]
    fn paid_five_hour_window_logic() {
        let h = 3600 * 1000i64;
        let now = 10_000_000_000i64;
        assert_eq!(paid_five_hour_window(&[], now), (0, 0));
        // one paid request starts the window
        assert_eq!(paid_five_hour_window(&[now - h], now), (now - h, now + 4 * h));
        // requests inside a running window do not move its start
        assert_eq!(
            paid_five_hour_window(&[now - 4 * h, now - h], now),
            (now - 4 * h, now + h)
        );
        // a gap of >= 5h starts a new window
        assert_eq!(
            paid_five_hour_window(&[now - 7 * h, now - 2 * h], now),
            (now - 2 * h, now + 3 * h)
        );
        // start, request inside, request after reset -> the third opens a new window
        assert_eq!(
            paid_five_hour_window(&[now - 9 * h, now - 5 * h + 60_000, now - 3 * h], now),
            (now - 3 * h, now + 2 * h)
        );
        // expired window
        assert_eq!(paid_five_hour_window(&[now - 6 * h], now), (0, 0));
        // exactly at the boundary a new window starts
        assert_eq!(
            paid_five_hour_window(&[now - 6 * h, now - h], now),
            (now - h, now + 4 * h)
        );
    }

    #[test]
    fn credential_sql_guard() {
        assert!(validate_credential_sql("SELECT value FROM credential WHERE active = 1 LIMIT 1").is_ok());
        assert!(validate_credential_sql("SELECT 1;").is_ok());
        assert!(validate_credential_sql("WITH x AS (SELECT 1) SELECT * FROM x").is_ok());
        for bad in [
            "DELETE FROM credential",
            "SELECT 1; DROP TABLE credential",
            "PRAGMA table_info(credential)",
            "ATTACH DATABASE 'x' AS y",
            "UPDATE credential SET value='x'",
            "",
        ] {
            assert!(validate_credential_sql(bad).is_err(), "must reject {bad}");
        }
    }
}
