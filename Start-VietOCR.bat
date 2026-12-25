@echo off
setlocal
title VietHandOCR - AI Server + Cloudflare
cd /d "%~dp0" || exit /b 1
set "VIETOCR_CONTROL_ONLY=0"
set "DOTNET_CLI_TELEMETRY_OPTOUT=1"
set "ROOT=services\compute"
set "PROJECT=%ROOT%\backend\VietOcr.Server"
set "TUNNEL=tools\Start-ComputeTunnel.ps1"
echo VietHandOCR - https://admin.quangnew.tech
where pwsh.exe >nul 2>&1 || (echo PowerShell 7 is required. & goto failed)
where dotnet.exe >nul 2>&1 || (echo .NET 10 SDK is required. & goto failed)
if not exist "%ROOT%\server.local.json" (echo Missing server.local.json. See DevTodo.md. & goto failed)
if not exist "%TUNNEL%" (echo Missing tunnel launcher. Run this file from the repository. & goto failed)

echo [1/3] Checking port 5080...
pwsh.exe -NoLogo -NoProfile -Command "$ErrorActionPreference='Stop'; $listener=Get-NetTCPConnection -State Listen -ErrorAction Stop | Where-Object LocalPort -eq 5080; if(!$listener){exit 0}; $p=Get-CimInstance Win32_Process -Filter ('ProcessId='+$listener[0].OwningProcess); if($p.CommandLine -match 'VietOcr\.Server\.(dll|exe)' -and (Invoke-RestMethod http://127.0.0.1:5080/api/health/live -TimeoutSec 5).status -eq 'alive'){exit 10}; exit 1"
if "%errorlevel%"=="10" goto running
if errorlevel 1 (echo Cannot safely use port 5080. No process was stopped. & goto failed)

echo [2/3] Preparing AI server...
dotnet build "%PROJECT%\VietOcr.Server.csproj" -c Release --nologo --verbosity quiet --disable-build-servers
if errorlevel 1 goto failed
echo [3/3] Starting Cloudflare Tunnel and AI server...
call :tunnel
if errorlevel 1 goto failed
cd /d "%ROOT%" || goto failed
echo Keep this window open. Check WorkerSpace on https://admin.quangnew.tech
echo Press Ctrl+C to stop the AI server. The tunnel runs in the background.
dotnet backend\VietOcr.Server\bin\Release\net10.0\VietOcr.Server.dll --urls http://127.0.0.1:5080
if errorlevel 1 goto failed
exit /b 0

:running
echo AI server is already running. Checking Cloudflare Tunnel...
call :tunnel
if errorlevel 1 goto failed
echo No duplicate server started.
exit /b 0

:tunnel
pwsh.exe -NoLogo -NoProfile -File "%TUNNEL%"
exit /b %errorlevel%

:failed
echo Startup failed. Check the message above and DevTodo.md.
pause
exit /b 1
