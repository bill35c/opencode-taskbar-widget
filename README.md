# OpenCode Limits — subscription limits & activity widget for the Windows 10 taskbar

*[Русская версия](README.ru.md)*

<p align="center">
  <img src="assets/preview.webp" width="420" alt="Animated preview of OpenCode Limits: the big limits window opens from the taskbar pill, switches limit tabs, shows active models, hides the model and collapses back, with the pill of three limit rings underneath">
</p>

A native Windows application that shows the remaining limits of your OpenCode Go
subscription (5 hour / week / month windows), active models and agent activity
in the notification area / on the taskbar. Your account is already authorized in
OpenCode, so the widget needs no separate sign-in.

- `dist/opencode-limits.exe` — executable (Rust)
- `dist/WebView2Loader.dll` — loader for the system WebView2 Runtime (must sit next to the exe)
- `dist/config.json` — created on first launch, edited by hand (see "Configuration"); when
  launched by the OpenCode Desktop plugin it is created next to the managed exe in
  `%APPDATA%\rune-opencode.stable\plugin-data\opencode-limits\config.json`
- UI language is detected automatically: Russian Windows → Russian, any other language → English. There is no in-app switch; `lang` in `config.json` (or `OC_LIMITS_LANG`) can force a language for testing
- `assets/preview.webp` — animated README header preview (840×1110, 12 s loop, 30 fps, WebP)
- `assets/preview.png` — static still of the presentation (840×1110, poster / fallback)
- `web/index.html` — the real panel UI, embedded into the exe at build time

---

## Contents

1. [What it looks like and how it behaves](#overview)
2. [How it works and where the data comes from](#how-it-works)
3. [Configuration — `config.json`](#configuration)
4. [Environment flags](#flags)
5. [Install, run, auto-start](#install)
6. [Security and privacy](#security)
7. [Performance (typical values)](#performance)
8. [OpenCode Desktop integration (managed mode)](#desktop-integration)
9. [Building](#building)
10. [Known limitations](#limitations)
11. [Background: why this project exists](#background)
12. [Legal notices, trademarks and third-party content](#legal)
13. [License](#license)

---

<a id="overview"></a>

## 1. What it looks like and how it behaves

### Taskbar widget
A small pill next to the notification area. It is a child window of the taskbar
itself (so the taskbar can never cover it; it behaves like the clock / language
indicator / pinned icons):

- active model logo (a number when several models are active; the full list is in the panel);
- separator;
- three rings `5h / 7d / 30d` — the arc shows the remaining limit, colors:
  green → yellow → red.

Orientation adapts to the taskbar: vertical taskbar → vertical pill (`42×179`),
horizontal taskbar → horizontal pill (`~179×42`). Size is 130% of the original layout.

- Left click — open/close the panel; right click — menu "Open / hide", "Refresh", "Exit".
- No hover effect — the widget always looks the same.
- Data refreshes in the background (local activity ~1.5 s, limits ~60 s); the widget
  repaints only when values actually change. While the tray overflow popup is open
  the widget repaint is frozen so it does not flicker.
- If Explorer restarts, the widget is recreated in the new taskbar (`pod::heartbeat`).

### Flyout panel (354×596 window)
- Header: plan and organization, connection status dot (green / gray = paused / red = error).
- Active model block: logo and name; with several models — a number and a list on
  hover/click with token shares.
- Main gauge: "remaining %", "Used $X / $limit", "Left $Y until limit",
  "Window resets" (countdown).
- Tabs `5 hours / Week / Month`. Each tab has a colored forecast dot: green — current
  burn pace fits until reset, yellow — tight (projected > 90% of limit), red —
  projected > 100% (may not last until reset).
- "Pace · last hour": average requests/min and tokens/min over the hour; bars are
  scaled to the busiest minute of the hour.
- "Activity over the hour": sparkline of 60 calendar minutes, 5-minute smoothing,
  caption "peak N msg/min".
- Footer: "Monthly spend", "Sessions today", "Live" (pause/resume auto-refresh) and
  "Model" (show/hide the model in the panel and the widget) buttons.

### Window behavior
- Opening: the window grows out of the widget center (320 ms, ease-in-out).
- Closing: it collapses back into the widget center (200 ms). The window itself is
  animated: position + window region (`SetWindowRgn`) + CSS scale of the content;
  nothing is drawn outside the shrinking panel, so there is no leftover dark
  background.
- The collapse origin is the real widget position (`pod::center()`), so the animation
  is correct for any taskbar orientation/position.
- Hiding: `Esc`, the X button, a click outside the panel (focus loss) or a click on
  the widget.
- While the animation runs, content updates (number tweens, chart) are deferred and
  applied afterwards, so there are no jitters.
- Protection against double click / focus-loss races and against the model list
  getting stuck (click on the model block opens the list, moving the pointer away or
  clicking outside closes it).

---

<a id="how-it-works"></a>

## 2. How it works and where the data comes from

The application is a single Rust process:

| Module | Purpose |
|---|---|
| `src/main.rs` | panel window (WebView2 via wry/tao), tray icon, event loop, window animations, polling threads, IPC |
| `src/data.rs` | `opencode.db` reader (SQLite, read-only), opencode.ai limits request, config, logging |
| `src/pod.rs` | taskbar widget: layered window (per-pixel alpha), GDI+ rendering, ring animations |
| `web/index.html` | panel UI (HTML/CSS/JS, embedded into the exe) |
| `assets/preview.webp` | README header animation (840×1110, 30 fps, 12 s loop) |
| `assets/preview.png` | static still from the animation (poster / fallback) |
| `assets/logos/` | provider logos (models.dev) as SVG and 64×64 BGRA rasters for GDI+ |
| `gui/plugin.toml`, `gui/app.js` | OpenCode Desktop host plugin (spawns the widget in managed mode) |
| `package.json`, `scripts/postinstall.cjs` | plugin package manifest for `opencode plugin add` (git/npm) |
| `Cargo.toml`, `Cargo.lock` | dependencies and exact versions |

### Data sources

**1. Account OAuth session — from the local OpenCode database**
`%USERPROFILE%\.local\share\opencode\opencode.db`, table `credential`
(`opencode` integration, `active=1`): JSON with the `access` token, expiry and
metadata (`email`, `orgID`, `orgName`). The database is opened read-only.
The token is read on every limits request (so a token refreshed by OpenCode is
picked up automatically) and is never stored by the widget.

**2. Limits — `https://opencode.ai/console/api/go/status`**
GET with `Authorization: Bearer <access>`, `x-org-id: <orgID>`,
`Accept: application/json`. The response contains the plan and meters
`access.meters.{fiveHour, week, month}`: `usedMicroCents`, `limitMicroCents`,
`startsAt`, `resetsAt` (100,000,000 micro-cents = $1), plus `access.startsAt`
(start of the monthly period). Polled every 60 s (configurable); when the panel is
opened — no more than once in 8 s.
The 5-hour reset countdown is computed locally from `opencode.db`: the window starts at
the first paid Go request (`opencode-go/*`, non-`-free`) and lasts 5 hours; free requests
(`opencode/*-free`) and models of other providers do not start it. While there is no
active paid window the countdown shows `--:--:--`. The dollar amounts still come from the
API; if the server itself started its 5h meter on a free request, the server meter may
reset earlier than the local countdown.

**3. Activity and models — from `opencode.db` (read-only)**
- `session_message` with `type='assistant'` for the last hour: `data.model.{id, providerID}`
  and `tokens.{input, output, reasoning}` (cache reads are ignored):
  - 60-minute histogram by calendar minutes (`time_created / 60000`);
  - hourly average requests/min and tokens/min + the busiest minute of the hour;
  - active models over 15 minutes (if idle — 24 hours, then the latest 400 messages).
- `session_v2`: number of sessions with `time_updated >=` local midnight — "Sessions today".
- "Requests" are assistant messages including every tool call step and sub-session,
  i.e. an agent activity metric, not billable requests. Model shares are token-based,
  not money-based. Hourly pace and activity include all models (including free ones);
  dollar limits come from the usage API, while the 5-hour window timer is derived
  locally from paid Go requests.

**4. Model logos**
SVGs are downloaded from `models.dev/logos/*.svg` once at build time and embedded
(SVG in the panel HTML, rasters in the exe). The app makes no network requests for
logos at runtime. Model → logo matching is by id (`deepseek`, `claude/opus/sonnet/haiku/fable`,
`gpt/codex/openai`, `gemini/google`, `kimi/moonshot`, `glm/zhipu`, `minimax`, `grok/xai`,
`mistral`, `meta/llama`, `nvidia/nemotron`, `stepfun/step*`, `longcat`, `mimo/xiaomi`;
unknown models use a generic icon).

### Threads and IPC
- Local activity thread: every `activity_poll_ms` (1500 ms) reads the DB and updates the snapshot.
- Limits thread: every `usage_poll_seconds` (60 s) requests `go/status` (or the fallback
  endpoint from the config) and updates the snapshot. On error the last good values are
  kept, the error is logged and the status dot turns red.
- Each update is pushed to the UI via `evaluate_script` (`window.__ocPush`) and
  invalidates the widget. UI → Rust: `window.ipc.postMessage` events `ready`, `refresh`,
  `live`, `settings`, `hide`.

### In-memory snapshot
`{ updatedAt, account{email, org, plan}, windows{5h,week,month:{used,limit,pctUsed,startsAt,resetsAt}},
models[{id,name,providerLabel,logo,color,share,…}], modelsScope, rates{req,reqPeak,tok,tokPeak},
hist[60], costMonth, sessionsToday, live, showModel, ok, error }`.
When the usage API returns percentages only (fallback endpoint), windows have `limit = 0`
and the panel displays percentages instead of dollar amounts.

### Tab forecast dots
`projected = used + (used / max(elapsed, 6% of window length)) * remaining`, compared to
`limit`: `≤ 0.9` — green, `≤ 1.0` — yellow, `> 1.0` — red. If `startsAt` is missing, a
fallback estimate by remaining share is used (≤20% — red, ≤45% — yellow).

---

<a id="configuration"></a>

## 3. Configuration — `config.json`

Created **once** on first launch next to `opencode-limits.exe` (if that directory is not
writable — in `%LOCALAPPDATA%\dev.opencode.limits\config.json`). The app **never
overwrites** an existing file: edit it by hand and restart the app. Invalid JSON is not
overwritten either: `config parse error (...)` goes to `widget.log` and the app starts
with defaults. UTF-8 with or without BOM is supported. An empty string means the default.

| Key | Default | Purpose |
|---|---|---|
| `db_path` | `""` → `%USERPROFILE%\.local\share\opencode\opencode.db` | path to the OpenCode database |
| `status_url` | `https://opencode.ai/console/api/go/status` | limits endpoint; must be `https://opencode.ai/...` (HTTPS, host `opencode.ai`, default port, no userinfo — otherwise the request is rejected before the token is sent) |
| `fallback_usage_url` | `""` | fallback percent endpoint, e.g. `https://opencode.ai/zen/go/v1/usage` (same URL restrictions); used when the primary fails; requires a Bearer key; the panel then shows percentages |
| `org_header` | `x-org-id` | organization header name |
| `credential_sql` | `""` → built-in SQL | query returning the credential JSON from the DB; only a single read-only `SELECT`/`WITH` query is accepted |
| `access_token_env` | `""` | environment variable name holding a ready Bearer token (DB not needed) |
| `org_id`, `org_name`, `email` | `""` | manual metadata overrides |
| `usage_poll_seconds` | `60` (min 15) | limits poll interval, seconds |
| `activity_poll_ms` | `1500` (min 300) | activity poll interval, ms |
| `lang` | `""` → auto | UI language: empty = detect from Windows (Russian UI → Russian, any other → English); `"ru"` / `"en"` force the language (also for testing) |

Things that cannot be fixed by config (e.g. brand-new field names in the API response)
are edited in `src/data.rs` (`meter()`, `fetch_primary()`, SQL in `read_local()`) and
require a rebuild.

---

<a id="flags"></a>

## 4. Environment flags

| Variable | Purpose |
|---|---|
| `OC_LIMITS_SHOW=1` | show the panel immediately on start (debug) |
| `OC_LIMITS_PIN=1` | do not hide the panel on focus loss |
| `OC_LIMITS_GPU=1` | WebView2 without `--single-process --disable-gpu` (hardware acceleration, more memory) |
| `OC_LIMITS_ARGS=...` | custom Chromium arguments for WebView2 |
| `OC_LIMITS_LANG=ru\|en` | force UI language (overrides config and Windows detection; handy for testing) |

---

<a id="install"></a>

## 5. Install, run, auto-start

1. Copy the whole `dist` folder (`opencode-limits.exe` + `WebView2Loader.dll`).
   WebView2 Runtime must be installed (Windows 10 normally already has it with Edge).
2. Run `opencode-limits.exe`. A second instance will not start (named mutex).
3. `dist\autostart-install.cmd` adds a Startup shortcut, `dist\autostart-remove.cmd` removes it.
4. Windows may hide the tray icon in the "^" overflow — drag it onto the taskbar if you
   want it always visible; the taskbar widget itself is always visible (while the taskbar is).

Log: `%LOCALAPPDATA%\dev.opencode.limits\widget.log` (rotates at ~300 KB).
WebView2 profile: `%LOCALAPPDATA%\dev.opencode.limits\webview2\`.

---

<a id="security"></a>

## 6. Security and privacy

- The app contains and stores no credentials: the token is read from the OpenCode
  database into memory and sent only to `opencode.ai` in the `Authorization` header
  together with `x-org-id`. Tokens/emails are never written to logs (the log contains
  limit amounts, timestamps and errors only; configured URLs are logged without
  userinfo, query or fragment).
- The only outbound traffic is the limits request (HTTPS only, rustls, certificate
  validation, no redirects). `status_url` and `fallback_usage_url` from the config are
  validated before use: the scheme must be `https`, the host must be exactly
  `opencode.ai`, the port must be the default one and userinfo is rejected — so the
  OAuth token can never be sent to another host. Everything else (activity, models,
  sessions) is read locally from `opencode.db` (read-only).
- The panel page loads no external resources (everything is embedded) and carries a
  strict CSP (`default-src 'none'`); WebView2 navigation to any other document and new
  windows are blocked, context menus and accelerator keys are disabled, HTML output is
  escaped, and IPC accepts only the small allowlisted message set (`ready`, `refresh`,
  `live`, `settings`, `hide`).
- The OpenCode Desktop plugin (`gui/app.js`) launches only
  `%APPDATA%\rune-opencode.stable\plugin-data\opencode-limits\opencode-limits.exe`
  (no configurable path, no `LOCALAPPDATA`/PATH guesses, no `cmd.exe` fallback);
  `plugin.log` contains only minimal lifecycle messages.
- `config.json` is part of the trust boundary: `credential_sql` accepts only a single
  read-only `SELECT`/`WITH` query, and the value of `access_token_env` is never logged.
- `opencode.db` (table `credential`) and `opencode.json` with API keys are your local
  secrets — do not attach them to anything you publish. `widget.log` and the WebView2
  profile may also contain account/spend information — do not publish them.
- The build is not code-signed — SmartScreen may warn on first launch.
- The internal console API (`console/api/go/status`) is undocumented and may change;
  use `status_url` / `fallback_usage_url` in the config in such cases (still limited to
  `https://opencode.ai/...`).

---

<a id="performance"></a>

## 7. Performance (typical values)

- Processes: 3 — `opencode-limits.exe`, one `msedgewebview2.exe` (`--single-process`,
  browser + renderer combined) and its crashpad handler.
- Memory (private): ~70–90 MB total at idle, may grow up to ~120 MB over a long session
  (WebView2 caches); a restart resets it. Working Set is higher because it includes
  shared WebView2 runtime pages.
- CPU: ~0.5–0.8% of one core at idle (DB polling, widget timer, occasional HTTP);
  WebView2 ~0% at idle. Brief spike while the open/close animation runs.
- GPU: not used (`--disable-gpu`, software rendering, no GPU process); with
  `OC_LIMITS_GPU=1` a GPU process appears and memory grows.
- Network: one HTTPS GET to `opencode.ai` every 60 s (~6–10 KB with TLS per request,
  roughly 0.4–0.8 MB/hour). Connections are not reused.
- Disk: writes only to `widget.log` (with rotation) and the WebView2 profile.

---

<a id="desktop-integration"></a>

## 8. OpenCode Desktop integration (managed mode)

The widget can be tied to OpenCode Desktop: while OpenCode Desktop is running, the
GUI plugin starts `opencode-limits.exe --managed`; when OpenCode Desktop exits, the
widget exits too. The menu item "Exit" in the widget closes it until OpenCode Desktop
is started again (no auto-respawn while OpenCode stays open).

- Plugin: `gui/plugin.toml` (`id = "opencode-limits"`, `capabilities = ["process"]`) +
  `gui/app.js` (app half, `plugin.defineApp`). The host starts the app half once per
  OpenCode Desktop process and supervises the spawned child.
- Managed mode args: `--managed` (the widget watches for `opencode-desktop.exe` and
  exits when it is gone; also optional `--parent-pid <pid>`).
- The OpenCode plugin JS runtime has no `process` / `__dirname`, so the plugin looks
  for the exe in `App.PluginDataDir()`:
  `%APPDATA%\rune-opencode.stable\plugin-data\opencode-limits\opencode-limits.exe`
  (and `WebView2Loader.dll` next to it). Only that file is launched — there is no
  configurable path and no `cmd.exe` fallback. `config.json` for a managed run is
  created there as well (next to the exe); the usual
  `%LOCALAPPDATA%\dev.opencode.limits\config.json` fallback still applies.

**Install manually**

1. Extract/copy the release (or repo) so that `dist\` and `gui\` are available.
2. Run `dist\install-opencode-plugin.cmd`: it copies `gui\plugin.toml`, `gui\app.js` and
   `gui\init.js` into `%USERPROFILE%\.config\opencode\plugins\opencode-limits\` and the widget
   (`opencode-limits.exe` + `WebView2Loader.dll`) into
   `%APPDATA%\rune-opencode.stable\plugin-data\opencode-limits\` and `%LOCALAPPDATA%\dev.opencode.limits\bin\`.
3. Restart OpenCode Desktop; approve the "OpenCode Limits Widget" plugin if asked
   (Settings → Extensions → Plugins). The tray icon of the standalone autostart is not
   needed with the plugin — remove it from Startup to avoid two instances.
4. `dist\uninstall-opencode-plugin.cmd` removes the plugin folder/files.

**Install through the repository (package)**

The repository is also an OpenCode plugin package: `package.json` exports
`./gui-experimental` → `./gui/plugin.toml` and its `postinstall` script copies the widget
into the plugin data directory. In OpenCode versions that support Git plugin installation:

```
opencode plugin add github:bill35c/opencode-taskbar-widget
```

Then restart OpenCode Desktop and approve the plugin.

**Known issue (tested with OpenCode Desktop 2.6.7 on Windows):** `opencode plugin add github:...`
fails before installing with `NpmInstallFailedError: ... git dep preparation failed` /
`Unrecognized flag: --force in command opencode` — a bug in the CLI's Git dependency
preparation, not in this package. If you hit it, use the manual install above
(`dist\install-opencode-plugin.cmd`); it is the recommended and tested way. For development
OpenCode Desktop supports `--plugin-dir <folder>`, `--plugin-hot`, `--plugin-index`
(`opencode plugin add <path>` is not accepted by the 2.6.7 CLI — only npm registry and Git
specifiers).

Logs: `%APPDATA%\rune-opencode.stable\plugin-data\opencode-limits\plugin.log` (plugin
app-half diagnostics) and `%LOCALAPPDATA%\dev.opencode.limits\widget.log` (`managed mode`
start/exit lines).

<a id="building"></a>

## 9. Building

Requires Rust (toolchain `x86_64-pc-windows-gnu` or `msvc`), Cargo and crates.io access.
Because of MinGW linker quirks it is recommended to put the `target` directory on an
ASCII-only path.

```bat
set CARGO_TARGET_DIR=C:\ascii\path\ocw-target
cargo build --release
```

After building, place `WebView2Loader.dll` next to `opencode-limits.exe` (it comes from
the `webview2-com-sys` crate, the `x64` folder). Final files live in `dist/`.

Unit tests: `cargo test` — endpoint allowlist, URL redaction, paid 5-hour window logic
(including zero-usage timer) and `credential_sql` guard.

Logo assets are already generated and included: `assets/logos/*.svg` and the rasters in
`assets/logos/raster/*.bgra` (with the SVG symbols embedded into `web/index.html`); no
separate logo build step is required.
Panel CSS/JS is embedded into the exe at compile time (`include_str!("../web/index.html")`).

To strip local build paths from the binary, build with:

```bat
set RUSTFLAGS=--remap-path-prefix=%USERPROFILE%=~
cargo build --release
```

---

<a id="limitations"></a>

## 10. Known limitations

- Depends on the internal OpenCode console API and `opencode.db` schema: changes may
  require edits in `src/data.rs` (partially covered by config).
- The access token is not refreshed by the widget itself: if it expired and OpenCode has
  not refreshed it, the panel shows a "token expired" error.
- WebView2 `--single-process` is a non-standard memory-saving mode; on rendering issues
  run with `OC_LIMITS_GPU=1` or custom `OC_LIMITS_ARGS`.
- DPI is read at startup; changing display scaling on the fly may shift the widget until
  restart. Unusual taskbar tweakers may affect the child window.
- "Requests/tokens per minute" is an estimate from assistant messages, not billing.

<a id="background"></a>

## 11. Background: why this project exists

One day my subagents spawned their own subagents on an almost most expensive model, and
I noticed it only after my limits were almost gone in half an hour. After that I started
thinking about the idea of controlling and immediately seeing what I use and how much I
consume without opening OpenCode Console every time.

The project does not claim to be logical or successful — it exists only as a tool for
people with a similar problem who did not think to disable expensive models in the
settings right away.

Built with the help of AI. There is no guarantee that it will be developed further —
only if real limitations appear with new OpenCode updates.

<a id="legal"></a>

## 12. Legal notices, trademarks and third-party content

- **Independent project.** OpenCode Limits is an unofficial, independent community tool.
  It is not affiliated with, endorsed by, sponsored by or approved by OpenCode / anomalyco,
  or by any model provider mentioned in the app (Anthropic, OpenAI, Google, DeepSeek,
  Moonshot AI, Zhipu AI, MiniMax, xAI, Mistral AI, Meta, NVIDIA, StepFun, LongCat, Xiaomi
  and others).
- **Trademarks and logos.** All product names, model names, logos and trademarks are the
  property of their respective owners. Provider logos are used only to identify the model
  that is currently active (nominative use for identification) and are taken from the
  public `models.dev` catalog; they are not part of the MIT-licensed work. If you are a
  rights holder and want a name or logo removed or changed, please open an issue in this
  repository or contact the repository owner via GitHub — a valid request will be handled
  promptly.
- **No OpenCode proprietary materials.** The repository contains no OpenCode source code,
  binaries, account data or other proprietary materials; "OpenCode" is used only
  descriptively (to describe what the widget reads and displays).
- **Internal APIs.** The app reads your own local `opencode.db` and an internal,
  undocumented OpenCode Console usage endpoint with your existing account session. The
  endpoint and data format may change or stop working at any time. The tool is intended
  only to visualize your own subscription usage; it does not bypass limits, quotas,
  billing or access controls, and you remain responsible for complying with OpenCode's
  terms and any applicable law.
- **No warranty / limitation of liability.** The software and documentation are provided
  "AS IS", without warranty of any kind. The author is not liable for any damages, lost
  data, account restrictions or other issues arising from use of the tool.
- **AI assistance.** Parts of the code and documentation were written with the help of
  AI; review the code and the security notes before using the tool.

<a id="license"></a>

## 13. License

MIT License — Copyright (c) 2026 bill35c. See [LICENSE](LICENSE) for the full text.
The MIT license covers the original source code, documentation and assets of this
project; third-party names, trademarks and model logos remain the property of their
respective owners (see Legal notices above).
