// Window half of the OpenCode Limits plugin.
// The plugin only needs the app half (app.js) to launch the taskbar widget while
// OpenCode Desktop is running; this entry is a minimal window half so Desktop's
// plugin page validates the plugin successfully ("the script has no init.js" otherwise).
const plugin = require("@opencode/plugin");

module.exports = plugin.defineWindow((_ctx) => {});
