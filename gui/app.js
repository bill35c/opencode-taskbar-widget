// App half of the OpenCode Limits GUI plugin.
// Spawns opencode-limits.exe in managed mode while OpenCode Desktop is running;
// the host kills the child when the plugin disposes or the app quits, and the
// widget itself exits when opencode-desktop.exe is no longer running.
const plugin = require("@opencode/plugin");

const LOG_FILE = "plugin.log";
const MAX_LOG = 8000;

function makeLogger(App) {
  let buf = "";
  return function log(msg) {
    try {
      const line = new Date().toISOString() + " " + msg + "\n";
      buf = (buf + line).slice(-MAX_LOG);
      if (App && typeof App.WriteDataFileAsync === "function") {
        Promise.resolve(App.WriteDataFileAsync(LOG_FILE, buf)).catch(() => {});
      }
    } catch (e) {}
    try {
      console.log("[opencode-limits] " + msg);
    } catch (e) {}
  };
}

function safeJson(v) {
  try {
    return JSON.stringify(v);
  } catch (e) {
    return "?";
  }
}

function envLocalAppData() {
  try {
    if (typeof process !== "undefined" && process.env && process.env.LOCALAPPDATA) {
      return String(process.env.LOCALAPPDATA);
    }
  } catch (e) {}
  return "";
}

function candidates(ctx, App) {
  const out = [];
  const opt = ctx && ctx.options ? ctx.options : {};
  if (typeof opt.exe_path === "string" && opt.exe_path) out.push(opt.exe_path);
  // 1) exe, положенный рядом с данными плагина (App.PluginDataDir) — работает без process/__dirname
  let dataDir = "";
  try {
    dataDir = App && typeof App.PluginDataDir === "function" ? String(App.PluginDataDir()) : "";
    if (dataDir) out.push(dataDir + "\\opencode-limits.exe");
  } catch (e) {}
  const lad = envLocalAppData();
  if (lad) {
    out.push(lad + "\\dev.opencode.limits\\bin\\opencode-limits.exe");
    out.push(lad + "\\Programs\\opencode-limits\\opencode-limits.exe");
  }
  // 2) вывод LOCALAPPDATA из пути plugin-data (Roaming → Local) на случай, если process недоступен
  if (dataDir && /\\Roaming\\/i.test(dataDir)) {
    const local = dataDir.replace(/\\Roaming\\/i, "\\Local\\");
    out.push(local + "\\dev.opencode.limits\\bin\\opencode-limits.exe");
  }
  try {
    if (typeof __dirname === "string" && __dirname) {
      // flat manual install: plugin folder contains the exe
      out.push(__dirname + "\\opencode-limits.exe");
      // package install: plugin lives in <pkg>/gui, exe in <pkg>/dist
      const parts = __dirname.split(/[\\/]+/);
      const base = parts[parts.length - 1];
      const parent = parts.slice(0, -1).join("\\");
      if (base === "gui") out.push(parent + "\\dist\\opencode-limits.exe");
      out.push(__dirname + "\\..\\dist\\opencode-limits.exe");
    }
  } catch (e) {}
  return out.filter((v, i, a) => v && a.indexOf(v) === i);
}

module.exports = plugin.defineApp((ctx) => {
  const App = ctx.GetService("App");
  const Process = ctx.GetService("Process");
  const log = makeLogger(App);

  let cli = "n/a";
  try {
    const cc = App.CliCommand ? App.CliCommand() : null;
    if (cc) cli = safeJson(cc);
  } catch (e) {}

  log(
    "app-half start; typeof_process=" + typeof process +
    "; localappdata=" + (envLocalAppData() || "n/a") +
    "; dirname=" + (typeof __dirname === "string" ? __dirname : "n/a") +
    "; dataDir=" + (App.PluginDataDir ? App.PluginDataDir() : "n/a") +
    "; cli=" + cli +
    "; options=" + safeJson(ctx.options || {})
  );

  const cands = candidates(ctx, App);
  log("candidates: " + cands.join(" ; "));

  let active = null;
  let stopped = false;
  let idx = 0;
  let cmdTried = false;

  function spawnCmdFallback() {
    if (stopped || cmdTried) return;
    cmdTried = true;
    try {
      const h = Process.Spawn({
        program: "cmd.exe",
        args: ["/c", "echo LOCALAPPDATA=%LOCALAPPDATA% & \"%LOCALAPPDATA%\\dev.opencode.limits\\bin\\opencode-limits.exe\" --managed"],
      });
      active = h;
      log("spawned via cmd fallback id=" + h.Id);
      try {
        h.Output.Connect((ev) => log("cmd out: " + safeJson(ev)));
      } catch (e) {}
      h.Exited.Connect((ev) => {
        if (active !== h) return;
        active = null;
        log("cmd fallback exited code=" + ev.code + " err=" + ev.error);
      });
    } catch (e) {
      log("cmd fallback failed: " + String(e));
    }
  }

  function tryNext() {
    if (stopped) return;
    if (idx >= cands.length) {
      spawnCmdFallback();
      return;
    }
    const path = cands[idx++];
    try {
      const h = Process.Spawn({ program: path, args: ["--managed"] });
      active = h;
      log("spawn attempt: " + path + " id=" + h.Id);
      h.Exited.Connect((ev) => {
        if (active !== h) return;
        active = null;
        if (ev && ev.error) {
          log("spawn error (" + path + "): " + ev.error);
          tryNext();
          return;
        }
        log(
          "widget exited code=" + ev.code +
          " killed=" + ev.killed +
          " timedOut=" + ev.timedOut +
          " (no respawn until OpenCode Desktop restarts)"
        );
      });
    } catch (e) {
      log("spawn threw (" + path + "): " + String(e));
      tryNext();
    }
  }

  tryNext();

  ctx.Disposing.Connect((reason) => {
    stopped = true;
    log("disposing: " + reason);
    try {
      if (active && active.Running && active.Running()) {
        active.Kill();
        log("killed widget");
      }
    } catch (e) {}
  });
});
