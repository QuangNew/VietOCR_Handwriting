$ErrorActionPreference='Stop'
Set-Location (Join-Path $PSScriptRoot '../services/compute')
if (!(Test-Path server.local.json)) {throw 'Missing server.local.json'}
$env:VIETOCR_CONTROL_ONLY='0'
if (Get-NetTCPConnection -State Listen | Where-Object LocalPort -eq 5080) {throw 'Port 5080 is occupied'}
dotnet build backend/VietOcr.Server/VietOcr.Server.csproj -c Release --nologo -v:q --disable-build-servers
if ($LASTEXITCODE -ne 0) {exit 1}
if (Get-NetTCPConnection -State Listen | Where-Object LocalPort -eq 5080) {throw 'Port 5080 is occupied'}
New-Item -ItemType Directory -Path runtime/logs -Force | Out-Null
$log="runtime/logs/ai-$(Get-Date -Format yyyyMMdd-HHmmss)"
Start-Process dotnet -ArgumentList 'backend/VietOcr.Server/bin/Release/net10.0/VietOcr.Server.dll --urls http://127.0.0.1:5080' -WindowStyle Hidden -RedirectStandardOutput "$log.log" -RedirectStandardError "$log.err.log"
