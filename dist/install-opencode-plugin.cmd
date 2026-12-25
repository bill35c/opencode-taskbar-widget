@echo off
setlocal
rem Manual install of the OpenCode Limits plugin for OpenCode Desktop.
rem Copies plugin files into %USERPROFILE%\.config\opencode\plugins\opencode-limits
rem and the widget exe into the plugin data directory + LocalAppData\bin.
set "PLUGIN_DIR=%USERPROFILE%\.config\opencode\plugins\opencode-limits"
set "DATA_DIR=%APPDATA%\rune-opencode.stable\plugin-data\opencode-limits"
set "BIN_DIR=%LOCALAPPDATA%\dev.opencode.limits\bin"
set "SRC_GUI=%~dp0..\gui"
if not exist "%SRC_GUI%\plugin.toml" set "SRC_GUI=%~dp0gui"
if not exist "%SRC_GUI%\plugin.toml" (
  echo [opencode-limits] plugin files ^(gui\plugin.toml, gui\app.js^) not found.
  echo Put this script next to the dist folder or extract the full release archive.
  pause
  exit /b 1
)
if not exist "%~dp0opencode-limits.exe" (
  echo [opencode-limits] opencode-limits.exe not found next to this script.
  pause
  exit /b 1
)
mkdir "%PLUGIN_DIR%" >nul 2>nul
mkdir "%DATA_DIR%" >nul 2>nul
mkdir "%BIN_DIR%" >nul 2>nul
copy /y "%SRC_GUI%\plugin.toml" "%PLUGIN_DIR%\plugin.toml" >nul
copy /y "%SRC_GUI%\app.js" "%PLUGIN_DIR%\app.js" >nul
copy /y "%SRC_GUI%\init.js" "%PLUGIN_DIR%\init.js" >nul
copy /y "%~dp0opencode-limits.exe" "%PLUGIN_DIR%\opencode-limits.exe" >nul
copy /y "%~dp0WebView2Loader.dll" "%PLUGIN_DIR%\WebView2Loader.dll" >nul
copy /y "%~dp0opencode-limits.exe" "%DATA_DIR%\opencode-limits.exe" >nul
copy /y "%~dp0WebView2Loader.dll" "%DATA_DIR%\WebView2Loader.dll" >nul
copy /y "%~dp0opencode-limits.exe" "%BIN_DIR%\opencode-limits.exe" >nul
copy /y "%~dp0WebView2Loader.dll" "%BIN_DIR%\WebView2Loader.dll" >nul
echo Installed:
echo   plugin: %PLUGIN_DIR%
echo   widget: %DATA_DIR%
echo Restart OpenCode Desktop and approve the "OpenCode Limits Widget" plugin if asked.
pause
