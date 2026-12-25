#Requires -Version 7
param([switch]$ComputeOnline)
$ErrorActionPreference = 'Stop'
$web = 'https://admin.quangnew.tech'
function Assert-Endpoint([string]$Url, [int]$Status) {
    $response = Invoke-WebRequest $Url -SkipHttpErrorCheck -MaximumRedirection 0 -TimeoutSec 100
    if ($response.StatusCode -ne $Status) {
        throw "$Url returned $($response.StatusCode), expected $Status"
    }
    Write-Output "OK $Status $Url"
}
Assert-Endpoint 'https://viethandocr-admin.onrender.com/api/health/live' 200
Assert-Endpoint "$web/" 200
Assert-Endpoint "$web/api/health/live" 200
Assert-Endpoint "$web/api/admin/snapshot" 401
Assert-Endpoint "$web/api/admin/clients" 401
Assert-Endpoint "$web/api/internal/v2/control/snapshot" 404
if ($ComputeOnline) {
    Assert-Endpoint 'http://127.0.0.1:5080/api/health/live' 200
    Assert-Endpoint 'https://ocr.quangnew.tech/api/admin/snapshot' 404
    Assert-Endpoint 'https://ocr.quangnew.tech/api/internal/v2/control/snapshot' 401
}
