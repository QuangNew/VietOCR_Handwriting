@echo off
setlocal
cd /d "%~dp0"
for /f "tokens=5" %%a in ('netstat -ano ^| findstr /R /C:":5080 .*LISTENING"') do (
    if not "%%a"=="0" (
        echo Stopping existing process on port 5080 ^(PID %%a^)...
        taskkill /PID %%a /T /F >nul 2>&1
    )
)
powershell.exe -NoProfile -File "%~dp0tools\Start-Server.ps1" %*
echo.
echo Server stopped. This console remains open.
pause
