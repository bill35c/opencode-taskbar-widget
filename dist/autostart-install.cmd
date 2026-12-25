@echo off
powershell -NoProfile -Command "$ws = New-Object -ComObject WScript.Shell; $lnk = $ws.CreateShortcut((Join-Path ([Environment]::GetFolderPath('Startup')) 'OpenCode Limits.lnk')); $lnk.TargetPath = Join-Path '%~dp0' 'opencode-limits.exe'; $lnk.WorkingDirectory = '%~dp0'; $lnk.Description = 'OpenCode лимиты'; $lnk.Save()"
echo Виджет добавлен в автозагрузку.
pause
