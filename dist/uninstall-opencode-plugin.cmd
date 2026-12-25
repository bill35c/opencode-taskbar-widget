@echo off
setlocal
set "PLUGIN_DIR=%USERPROFILE%\.config\opencode\plugins\opencode-limits"
set "DATA_DIR=%APPDATA%\rune-opencode.stable\plugin-data\opencode-limits"
taskkill /im opencode-limits.exe /f >nul 2>nul
if exist "%PLUGIN_DIR%" rmdir /s /q "%PLUGIN_DIR%"
if exist "%DATA_DIR%\opencode-limits.exe" del /f /q "%DATA_DIR%\opencode-limits.exe"
if exist "%DATA_DIR%\WebView2Loader.dll" del /f /q "%DATA_DIR%\WebView2Loader.dll"
echo OpenCode Limits plugin removed. Restart OpenCode Desktop to unload it.
pause
