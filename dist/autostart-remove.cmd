@echo off
powershell -NoProfile -Command "Remove-Item (Join-Path ([Environment]::GetFolderPath('Startup')) 'OpenCode Limits.lnk') -ErrorAction SilentlyContinue"
echo Виджет убран из автозагрузки.
pause
