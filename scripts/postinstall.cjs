// Copies the widget executable into the OpenCode plugin data directory after
// `opencode plugin add` (npm/git install). The OpenCode plugin runtime has no
// `process`/`__dirname`, so the plugin locates the exe via App.PluginDataDir().
const fs = require("fs");
const path = require("path");
const os = require("os");

const pkgRoot = path.resolve(__dirname, "..");
const srcExe = path.join(pkgRoot, "dist", "opencode-limits.exe");
const srcDll = path.join(pkgRoot, "dist", "WebView2Loader.dll");

if (!fs.existsSync(srcExe)) {
  console.log("[opencode-limits] dist/opencode-limits.exe not found, skipping copy");
  process.exit(0);
}

const targets = [];
if (process.env.APPDATA) {
  targets.push(path.join(process.env.APPDATA, "rune-opencode.stable", "plugin-data", "opencode-limits"));
}
if (process.env.LOCALAPPDATA) {
  targets.push(path.join(process.env.LOCALAPPDATA, "dev.opencode.limits", "bin"));
} else {
  targets.push(path.join(os.homedir(), "AppData", "Local", "dev.opencode.limits", "bin"));
}

for (const dir of targets) {
  try {
    fs.mkdirSync(dir, { recursive: true });
    fs.copyFileSync(srcExe, path.join(dir, "opencode-limits.exe"));
    if (fs.existsSync(srcDll)) fs.copyFileSync(srcDll, path.join(dir, "WebView2Loader.dll"));
    console.log("[opencode-limits] copied widget to " + dir);
  } catch (e) {
    if (e && (e.code === "EBUSY" || e.code === "EPERM")) {
      console.log("[opencode-limits] widget is running from " + dir + ", update will apply after restart");
    } else {
      console.log("[opencode-limits] failed to copy to " + dir + ": " + e.message);
    }
  }
}
