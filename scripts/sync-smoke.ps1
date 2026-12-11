#Requires -Version 5.1
<#
.SYNOPSIS
  End-to-end sync smoke test: one hub + two backends on loopback.

.DESCRIPTION
  Starts a temporary sync-server and two standalone backends with enabled sync,
  bootstraps device A, restores device B from the snapshot, creates and edits a
  card, runs both devices, and compares GET /api/issues.

  Uses free ports and a temporary data directory; never touches an existing
  board on port 17820. Prints PASS or the first difference, then stops the
  processes and removes the temporary data unless -KeepData is supplied.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts/sync-smoke.ps1
#>
param(
    [switch]$SkipBuild,
    [switch]$KeepData
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$token = 'sync-smoke-token'
$tenantId = '00000000-0000-0000-0000-000000000001'
$processes = @()
$tempRoot = $null
$failed = $false

function Get-FreePort {
    $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
    $listener.Start()
    try { return $listener.LocalEndpoint.Port } finally { $listener.Stop() }
}

function Write-Utf8NoBom([string]$Path, [string]$Text) {
    [System.IO.File]::WriteAllText($Path, $Text, [System.Text.UTF8Encoding]::new($false))
}

function Invoke-Api {
    param(
        [string]$Base,
        [string]$Method,
        [string]$Path,
        $Body = $null
    )
    $headers = @{
        Authorization = "Bearer $token"
        'X-Tenant-ID' = $tenantId
    }
    $arguments = @{
        Method = $Method
        Uri = "$Base$Path"
        Headers = $headers
        TimeoutSec = 60
        UseBasicParsing = $true
    }
    if ($null -ne $Body) {
        $arguments.ContentType = 'application/json; charset=utf-8'
        $arguments.Body = ($Body | ConvertTo-Json -Depth 20 -Compress)
    }
    $response = Invoke-WebRequest @arguments
    if ([string]::IsNullOrWhiteSpace($response.Content)) { return $null }
    return $response.Content | ConvertFrom-Json
}

function Wait-Healthy([string]$Base, [System.Diagnostics.Process]$Process) {
    for ($attempt = 0; $attempt -lt 120; $attempt++) {
        if ($Process.HasExited) {
            throw "process $($Process.Id) exited before becoming healthy (exit $($Process.ExitCode))"
        }
        try {
            $null = Invoke-WebRequest -Uri "$Base/api/health" -TimeoutSec 2 -UseBasicParsing
            return
        } catch {
            Start-Sleep -Milliseconds 250
        }
    }
    throw "server at $Base did not become healthy"
}

function Get-NormalizedIssues([string]$Base) {
    $body = Invoke-Api $Base GET '/api/issues?include_archived=true&limit=2000'
    $items = @($body.items | ForEach-Object {
        [pscustomobject]@{
            id = $_.id
            number = $_.number
            title = $_.title
            description = $_.description
            status = $_.status
            priority = $_.priority
            project_id = $_.project_id
            labels = @($_.labels | ForEach-Object { $_.id } | Sort-Object)
        }
    } | Sort-Object id)
    return ($items | ConvertTo-Json -Depth 10 -Compress)
}

try {
    if (-not $SkipBuild) {
        Push-Location $root
        try {
            & cargo build -p lighthouse-task-board-sync-server -p lighthouse-task-board-backend
            if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
        } finally {
            Pop-Location
        }
    }

    $hubExe = Join-Path $root 'target/debug/sync-server.exe'
    $backendExe = Join-Path $root 'target/debug/server.exe'
    if (-not (Test-Path $hubExe)) { throw "missing $hubExe (run without -SkipBuild)" }
    if (-not (Test-Path $backendExe)) { throw "missing $backendExe (run without -SkipBuild)" }

    $tempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("lighthouse-sync-smoke-" + [guid]::NewGuid().ToString('N'))
    $hubData = Join-Path $tempRoot 'hub'
    $aData = Join-Path $tempRoot 'device-a'
    $bData = Join-Path $tempRoot 'device-b'
    New-Item -ItemType Directory -Force -Path $hubData, $aData, $bData | Out-Null

    $hubPort = Get-FreePort
    $aPort = Get-FreePort
    $bPort = Get-FreePort
    $hubUrl = "http://127.0.0.1:$hubPort"
    $aUrl = "http://127.0.0.1:$aPort"
    $bUrl = "http://127.0.0.1:$bPort"

    Write-Host "hub:       $hubUrl ($hubData)"
    Write-Host "device A:  $aUrl ($aData)"
    Write-Host "device B:  $bUrl ($bData)"

    $null = & $hubExe init --data-dir $hubData --name 'Smoke workspace' 2>&1
    if ($LASTEXITCODE -ne 0) { throw 'sync-server init failed' }
    $keyA = ((& $hubExe --data-dir $hubData key create --name 'smoke-a' 2>&1 | Out-String) -split "`n" |
        Where-Object { $_ -match '^\s+key:\s+(\S+)' } |
        ForEach-Object { $Matches[1] } | Select-Object -First 1)
    $keyB = ((& $hubExe --data-dir $hubData key create --name 'smoke-b' 2>&1 | Out-String) -split "`n" |
        Where-Object { $_ -match '^\s+key:\s+(\S+)' } |
        ForEach-Object { $Matches[1] } | Select-Object -First 1)
    if (-not $keyA -or -not $keyB) { throw 'failed to create device keys' }

    $syncA = @{ enabled = $true; server_url = $hubUrl; device_name = 'smoke-a' } | ConvertTo-Json -Compress
    $syncB = @{ enabled = $true; server_url = $hubUrl; device_name = 'smoke-b' } | ConvertTo-Json -Compress
    Write-Utf8NoBom (Join-Path $aData 'sync.json') $syncA
    Write-Utf8NoBom (Join-Path $aData 'sync-key') $keyA
    Write-Utf8NoBom (Join-Path $bData 'sync.json') $syncB
    Write-Utf8NoBom (Join-Path $bData 'sync-key') $keyB

    $hubProcess = Start-Process -FilePath $hubExe `
        -ArgumentList @('serve', '--data-dir', $hubData, '--bind', "127.0.0.1:$hubPort") `
        -PassThru -WindowStyle Hidden `
        -RedirectStandardOutput (Join-Path $tempRoot 'hub.out.log') `
        -RedirectStandardError (Join-Path $tempRoot 'hub.err.log')
    $processes += $hubProcess
    Wait-Healthy $hubUrl $hubProcess

    function Start-Backend([string]$DataDir, [int]$Port, [string]$Name) {
        $dbUrl = 'sqlite://' + ((Join-Path $DataDir 'lighthouse-task-board.db') -replace '\\', '/')
        $process = Start-Process -FilePath $backendExe `
            -ArgumentList @('--db', $dbUrl, '--port', "$Port", '--token', $token) `
            -PassThru -WindowStyle Hidden `
            -RedirectStandardOutput (Join-Path $DataDir 'server.out.log') `
            -RedirectStandardError (Join-Path $DataDir 'server.err.log')
        $script:processes += $process
        Wait-Healthy "http://127.0.0.1:$Port" $process
        return $process
    }

    $aProcess = Start-Backend $aData $aPort 'A'
    $bProcess = Start-Backend $bData $bPort 'B'

    $seed = Invoke-Api $aUrl POST '/api/issues' @{ title = 'Smoke seed' }
    $null = Invoke-Api $aUrl POST '/api/sync/bootstrap'
    $null = Invoke-Api $bUrl POST '/api/sync/restore'

    $created = Invoke-Api $aUrl POST '/api/issues' @{ title = 'Smoke card' }
    $null = Invoke-Api $aUrl POST '/api/sync/run'
    $null = Invoke-Api $bUrl POST '/api/sync/run'

    $bCard = Invoke-Api $bUrl GET "/api/issues/$($created.id)"
    if ($bCard.number -ne $created.number) {
        throw "B sees number $($bCard.number), expected $($created.number)"
    }

    $null = Invoke-Api $aUrl PATCH "/api/issues/$($created.id)" @{ description = 'edited by A' }
    $null = Invoke-Api $bUrl POST "/api/issues/$($created.id)/move" @{ status = 'in_progress' }
    $null = Invoke-Api $aUrl POST '/api/sync/run'
    $null = Invoke-Api $bUrl POST '/api/sync/run'
    $null = Invoke-Api $aUrl POST '/api/sync/run'

    $issuesA = Get-NormalizedIssues $aUrl
    $issuesB = Get-NormalizedIssues $bUrl
    if ($issuesA -ne $issuesB) {
        Write-Host 'DIFFERENCE between device A and device B:' -ForegroundColor Red
        Write-Host "A: $issuesA"
        Write-Host "B: $issuesB"
        throw 'devices did not converge'
    }
    $final = $issuesA | ConvertFrom-Json
    $card = $final | Where-Object { $_.id -eq $created.id }
    if ($card.description -ne 'edited by A' -or $card.status -ne 'in_progress') {
        throw "card fields did not converge: $($card | ConvertTo-Json -Compress)"
    }

    Write-Host "PASS: $($final.Count) issues converged (seed $($seed.number), card $($created.number))" -ForegroundColor Green
} catch {
    $failed = $true
    Write-Host "FAIL: $($_.Exception.Message)" -ForegroundColor Red
    if ($tempRoot) {
        Write-Host "device A data: $(Join-Path $tempRoot 'device-a')"
        Write-Host "device B data: $(Join-Path $tempRoot 'device-b')"
        Write-Host "hub data:      $(Join-Path $tempRoot 'hub')"
    }
} finally {
    foreach ($process in $processes) {
        if ($null -ne $process -and -not $process.HasExited) {
            try { Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue } catch { }
        }
    }
    if ($tempRoot -and -not $KeepData -and -not $failed) {
        Remove-Item -Recurse -Force -Path $tempRoot -ErrorAction SilentlyContinue
    } elseif ($tempRoot -and $KeepData) {
        Write-Host "kept temporary data at $tempRoot"
    }
}

if ($failed) { exit 1 }
exit 0
