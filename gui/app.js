// App half of the OpenCode Limits GUI plugin.
// Starts opencode-limits.exe --managed from the plugin data directory while
// OpenCode Desktop is running; the host kills the child when the plugin half is
// disposed, and the widget itself exits when opencode-desktop.exe is gone.
const plugin = require("@opencode/plugin");

const LOG_FILE = "plugin.log";
const MAX_LOG = 8000;
const EXE_NAME = "opencode-limits.exe";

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

module.exports = plugin.defineApp((ctx) => {
  const App = ctx.GetService("App");
  const Process = ctx.GetService("Process");
  const log = makeLogger(App);

  // Only the executable placed in the plugin's data directory by the installer is
  // launched: no configurable path, no LOCALAPPDATA/PATH guesses, no cmd.exe fallback.
  let dataDir = "";
  try {
    dataDir = App && typeof App.PluginDataDir === "function" ? String(App.PluginDataDir()) : "";
  } catch (e) {}
  if (!dataDir) {
    log("plugin data dir is unavailable; widget not started");
    return;
  }
  const exe = dataDir + "\\" + EXE_NAME;

  let active = null;

  try {
    const h = Process.Spawn({ program: exe, args: ["--managed"] });
    active = h;
    log("spawned widget id=" + h.Id);
    h.Exited.Connect((ev) => {
      if (active !== h) return;
      active = null;
      if (ev && ev.error) {
        log("widget spawn error: " + ev.error);
      } else {
        log(
          "widget exited code=" + ev.code +
          " killed=" + ev.killed +
          " timedOut=" + ev.timedOut +
          " (no respawn until OpenCode Desktop restarts)"
        );
      }
    });
  } catch (e) {
    log("widget spawn failed: " + String(e));
  }

  ctx.Disposing.Connect((reason) => {
    log("disposing: " + reason);
    try {
      if (active && active.Running && active.Running()) {
        active.Kill();
        log("killed widget");
      }
    } catch (e) {}
  });
});
