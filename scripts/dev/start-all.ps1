<#
.SYNOPSIS
    Starts all kunlun services locally in C → B → A order (Windows PowerShell 5.1+).

.DESCRIPTION
    Host C: kunlun-quote                    wait for 9130, 9131
            kunlun-order                    wait for 9999
    Host B: kunlun-system                   wait for 7777, 7778 (manager listener), 7779 (admin),
                                            7780 (client-update listener)
            launcher mode (default): system starts data → position → account → dispatch → reply
                                     in order, then waits for 9110, 9111, 9120, 9121, 9101, 9102,
                                     8080, 8081 (only with [dma] enabled = true in dispatch.toml),
                                     and 4880
            -Separate: start data (9110/9111), position (9120/9121), account (9101), dispatch
                       (9102/8080, and 8081 with DMA enabled), and reply (4880) individually;
                       requires [launcher] enabled = false in system.toml
    Host A: kunlun-gateway                  wait for 8888, 8889, 8890 (backup listeners)

    Each service runs in a hidden console window, so closing the current terminal does not affect it. stdout is written to
    <LogDir>\<svc>.log and stderr to <LogDir>\<svc>.stderr.log; previous logs are retained as *.prev.log.
    In launcher mode, data, position, account, dispatch, and reply output is merged into system.log. PIDs go to <LogDir>\pids\.
    The working directory is fixed to the repository root, which anchors relative data\ and logs\ configuration paths.
    Stop services with scripts\dev\stop-all.ps1.

    Waited ports are the configs/dev defaults; update this script's port list when bind addresses change.

    Environment file: $env:KUNLUN_ENV_FILE, otherwise <repo>\.env (template: .env.example), is
    parsed into this process's environment before the services start, so they inherit its
    host addresses, client secrets, and database settings. Variables that are already set keep
    their values. Without the file the services fall back to loopback addresses, account stops
    at startup because KUNLUN_CLORDID_KEY is missing, and data stops because KUNLUN_DB_PASSWORD
    is missing. kunlun-system creates its
    first manager-app admin only from KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH. KUNLUN_CONFIG_DIR and
    KUNLUN_CARGO_FEATURES may come from the file too; the configuration directory in use is set
    as KUNLUN_CONFIG_DIR for the services.

.PARAMETER Release
    Uses release binaries (default: debug).

.PARAMETER Build
    Runs cargo build --workspace --bins without the desktop Apps (--exclude kunlun-trading-app
    --exclude kunlun-chan) before startup, with --features $env:KUNLUN_CARGO_FEATURES when it is set
    (comma- or space-separated, e.g. kunlun-quote/cn-vendor-sources).

.PARAMETER TargetDir
    Cargo target directory (defaults to $env:CARGO_TARGET_DIR, or repository target when unset).

.PARAMETER ConfigDir
    Configuration directory (default: $env:KUNLUN_CONFIG_DIR, else configs/dev).

.PARAMETER LogDir
    Log directory (default: logs).

.PARAMETER Separate
    Starts data, position, account, dispatch, and reply individually without the system launcher.

.PARAMETER TimeoutSec
    Maximum wait per port in seconds (default: 60).

.EXAMPLE
    .\scripts\dev\start-all.ps1 -Build

.EXAMPLE
    $env:CARGO_TARGET_DIR = '<target-dir>'; .\scripts\dev\start-all.ps1 -Release
#>
[CmdletBinding()]
param(
    [switch]$Release,
    [switch]$Build,
    [string]$TargetDir = '',
    [string]$ConfigDir = '',
    [string]$LogDir = 'logs',
    [switch]$Separate,
    [int]$TimeoutSec = 60
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
Set-Location -LiteralPath $RepoRoot
. (Join-Path $RepoRoot 'scripts\lib\klog.ps1')

# ---------------------------------------------------------------- environment file

# Parses a .env file into this process's environment (inherited by Start-Process).
# Syntax matches the services' parser: KEY=VALUE per line, `#` comments, optional
# leading `export`; values are unquoted (trimmed, " #" starts an inline comment),
# single-quoted (literal) or double-quoted (\n \r \t \" \ \$ escapes, no interpolation).
# Variables that are already set keep their values. Returns @(loaded, kept).
function Import-KunlunEnvFile {
    param([string]$Path)
    $lines = [System.IO.File]::ReadAllLines($Path, [System.Text.Encoding]::UTF8)
    $loaded = 0
    $kept = 0
    for ($i = 0; $i -lt $lines.Count; $i++) {
        $where = '{0}:{1}' -f $Path, ($i + 1)
        $line = $lines[$i].TrimStart()
        if ($line.Length -eq 0 -or $line.StartsWith('#')) { continue }
        if ($line -match '^export[ \t]+') { $line = $line.Substring($Matches[0].Length) }
        $eq = $line.IndexOf('=')
        if ($eq -lt 0) { throw ('{0}: expected KEY=VALUE' -f $where) }
        $key = $line.Substring(0, $eq).TrimEnd()
        if ($key -cnotmatch '^[A-Za-z_][A-Za-z0-9_]*$') { throw ('{0}: invalid variable name "{1}"' -f $where, $key) }
        $raw = $line.Substring($eq + 1)
        $rest = $raw.TrimStart(' ', "`t")
        if ($rest.StartsWith("'")) {
            $end = $rest.IndexOf("'", 1)
            if ($end -lt 0) { throw ('{0}: unterminated single-quoted value' -f $where) }
            $value = $rest.Substring(1, $end - 1)
        }
        elseif ($rest.StartsWith('"')) {
            $sb = New-Object System.Text.StringBuilder
            $closed = $false
            for ($j = 1; $j -lt $rest.Length; $j++) {
                $c = [string]$rest[$j]
                if ($c -eq '"') { $closed = $true; break }
                if (($c -eq '\') -and ($j + 1 -lt $rest.Length)) {
                    $j++
                    $e = [string]$rest[$j]
                    if ($e -ceq 'n') { [void]$sb.Append("`n") }
                    elseif ($e -ceq 'r') { [void]$sb.Append("`r") }
                    elseif ($e -ceq 't') { [void]$sb.Append("`t") }
                    elseif (($e -eq '"') -or ($e -eq '\') -or ($e -eq '$')) { [void]$sb.Append($e) }
                    else { [void]$sb.Append('\').Append($e) }
                    continue
                }
                [void]$sb.Append($c)
            }
            if (-not $closed) { throw ('{0}: unterminated double-quoted value' -f $where) }
            $value = $sb.ToString()
        }
        else {
            $m = [regex]::Match($raw, '[ \t]#')
            if ($m.Success) { $raw = $raw.Substring(0, $m.Index) }
            $value = $raw.Trim()
        }
        if ($null -ne [Environment]::GetEnvironmentVariable($key, 'Process')) { $kept++; continue }
        [Environment]::SetEnvironmentVariable($key, $value, 'Process')
        $loaded++
    }
    return @($loaded, $kept)
}

$EnvFile = $env:KUNLUN_ENV_FILE
if ([string]::IsNullOrEmpty($EnvFile)) { $EnvFile = Join-Path $RepoRoot '.env' }
elseif (-not [System.IO.Path]::IsPathRooted($EnvFile)) { $EnvFile = Join-Path $RepoRoot $EnvFile }
if (Test-Path -LiteralPath $EnvFile) {
    try { $envCounts = Import-KunlunEnvFile -Path $EnvFile }
    catch {
        Write-KLog 'ERROR' 'dev.env' ('file="{0}" msg="{1}"' -f $EnvFile, $_.Exception.Message)
        exit 1
    }
    Write-KLog 'INFO' 'dev.env' ('file="{0}" state=loaded keys={1} kept_from_caller={2}' -f $EnvFile, $envCounts[0], $envCounts[1])
}
else {
    Write-KLog 'WARN' 'dev.env' ('file="{0}" state=not_found hint="copy .env.example to .env and fill in the secrets"' -f $EnvFile)
}

# -ConfigDir, else KUNLUN_CONFIG_DIR (caller or env file), else configs/dev; set for the services
# so that a configuration naming its files as ${KUNLUN_CONFIG_DIR}/... reads the same directory.
if ([string]::IsNullOrEmpty($ConfigDir)) {
    if (-not [string]::IsNullOrEmpty($env:KUNLUN_CONFIG_DIR)) { $ConfigDir = $env:KUNLUN_CONFIG_DIR }
    else { $ConfigDir = 'configs/dev' }
}
$env:KUNLUN_CONFIG_DIR = $ConfigDir

if ([string]::IsNullOrEmpty($TargetDir)) {
    if (-not [string]::IsNullOrEmpty($env:CARGO_TARGET_DIR)) { $TargetDir = $env:CARGO_TARGET_DIR }
    else { $TargetDir = Join-Path $RepoRoot 'target' }
}
$ProfileName = 'debug'
if ($Release) { $ProfileName = 'release' }

if ($Build) {
    $cargoArgs = @('build', '--workspace', '--bins', '--exclude', 'kunlun-trading-app', '--exclude', 'kunlun-chan')
    if ($Release) { $cargoArgs += '--release' }
    $features = @()
    if (-not [string]::IsNullOrEmpty($env:KUNLUN_CARGO_FEATURES)) {
        $features = @($env:KUNLUN_CARGO_FEATURES -split '[,\s]+' | Where-Object { $_ -ne '' })
    }
    if ($features.Count -gt 0) { $cargoArgs += @('--features', ($features -join ',')) }
    Write-KLog 'INFO' 'dev.start' ('step=build profile={0} target_dir="{1}" features={2}' -f $ProfileName, $TargetDir, $(if ($features.Count -gt 0) { $features -join ',' } else { '-' }))
    $savedTargetDir = $env:CARGO_TARGET_DIR
    $env:CARGO_TARGET_DIR = $TargetDir
    try { & cargo @cargoArgs } finally { $env:CARGO_TARGET_DIR = $savedTargetDir }
    if ($LASTEXITCODE -ne 0) {
        Write-KLog 'ERROR' 'dev.start' ('step=build exit={0}' -f $LASTEXITCODE)
        exit 1
    }
}

$BinDir = Join-Path $TargetDir $ProfileName
$PidDir = Join-Path $LogDir 'pids'
New-Item -ItemType Directory -Force -Path $LogDir | Out-Null
New-Item -ItemType Directory -Force -Path $PidDir | Out-Null

foreach ($svc in @('quote', 'order', 'system', 'gateway', 'data', 'position', 'account', 'dispatch', 'reply')) {
    $exe = Join-Path $BinDir ('kunlun-{0}.exe' -f $svc)
    if (-not (Test-Path -LiteralPath $exe)) {
        Write-KLog 'ERROR' 'dev.start' ('msg="binary not found" path="{0}" hint="run with -Build"' -f $exe)
        exit 1
    }
}

# ---------------------------------------------------------------- helpers

function Test-PortListening {
    param([int]$Port)
    $listeners = [System.Net.NetworkInformation.IPGlobalProperties]::GetIPGlobalProperties().GetActiveTcpListeners()
    foreach ($ep in $listeners) {
        if ($ep.Port -eq $Port) { return $true }
    }
    return $false
}

function Get-AliveProcess {
    param([string]$PidFile)
    if (-not (Test-Path -LiteralPath $PidFile)) { return $null }
    $raw = Get-Content -LiteralPath $PidFile -TotalCount 1 -ErrorAction SilentlyContinue
    $procId = 0
    if (-not [int]::TryParse([string]$raw, [ref]$procId)) { return $null }
    return Get-Process -Id $procId -ErrorAction SilentlyContinue
}

function Start-KunlunService {
    param([string]$Name)
    $pidFile = Join-Path $PidDir ('{0}.pid' -f $Name)
    $running = Get-AliveProcess -PidFile $pidFile
    if ($null -ne $running) {
        Write-KLog 'ERROR' 'dev.start' ('svc={0} pid={1} msg="already running; run stop-all.ps1 first"' -f $Name, $running.Id)
        exit 1
    }
    $config = '{0}/{1}/{1}.toml' -f $ConfigDir, $Name
    if (-not (Test-Path -LiteralPath $config)) {
        Write-KLog 'ERROR' 'dev.start' ('svc={0} msg="config not found" path="{1}"' -f $Name, $config)
        exit 1
    }
    $exe = Join-Path $BinDir ('kunlun-{0}.exe' -f $Name)
    $out = Join-Path $LogDir ('{0}.log' -f $Name)
    $err = Join-Path $LogDir ('{0}.stderr.log' -f $Name)
    foreach ($f in @($out, $err)) {
        if (Test-Path -LiteralPath $f) {
            $prev = [System.IO.Path]::ChangeExtension($f, '.prev.log')
            Move-Item -LiteralPath $f -Destination $prev -Force
        }
    }
    $argLine = '--config "{0}"' -f $config
    $proc = Start-Process -FilePath $exe -ArgumentList $argLine -WorkingDirectory $RepoRoot `
        -RedirectStandardOutput $out -RedirectStandardError $err -WindowStyle Hidden -PassThru
    Set-Content -LiteralPath $pidFile -Value $proc.Id -Encoding Ascii
    Write-KLog 'INFO' 'dev.start' ('svc={0} pid={1} log="{2}"' -f $Name, $proc.Id, $out)
}

function Wait-KunlunPort {
    param([string]$Name, [int]$Port)
    $proc = Get-AliveProcess -PidFile (Join-Path $PidDir ('{0}.pid' -f $Name))
    $deadline = [DateTime]::UtcNow.AddSeconds($TimeoutSec)
    while (-not (Test-PortListening -Port $Port)) {
        if (($null -eq $proc) -or $proc.HasExited) {
            Write-KLog 'ERROR' 'dev.wait' ('svc={0} port={1} msg="process exited before listening"' -f $Name, $Port)
            foreach ($f in @('{0}.log', '{0}.stderr.log')) {
                $path = Join-Path $LogDir ($f -f $Name)
                if (Test-Path -LiteralPath $path) { Get-Content -LiteralPath $path -Tail 20 }
            }
            exit 1
        }
        if ([DateTime]::UtcNow -ge $deadline) {
            Write-KLog 'ERROR' 'dev.wait' ('svc={0} port={1} tmo_s={2} msg="port not listening"' -f $Name, $Port, $TimeoutSec)
            exit 1
        }
        Start-Sleep -Milliseconds 200
    }
    Write-KLog 'INFO' 'dev.wait' ('svc={0} port={1} st=listening' -f $Name, $Port)
}

# Whether dispatch listens for DMA clients ([dma] enabled = true in dispatch.toml): its port 8081
# is checked and waited for only then. An absent key, section or file is off, like dispatch's default.
function Test-DmaEnabled {
    $file = Join-Path $ConfigDir 'dispatch/dispatch.toml'
    if (-not (Test-Path -LiteralPath $file)) { return $false }
    $inDma = $false
    $enabled = $false
    foreach ($line in [System.IO.File]::ReadAllLines((Resolve-Path -LiteralPath $file).Path, [System.Text.Encoding]::UTF8)) {
        if ($line -match '^\s*\[') {
            $inDma = ($line -match '^\s*\[dma\]\s*(#.*)?$')
            continue
        }
        if ($inDma -and ($line -match '^\s*enabled\s*=\s*([A-Za-z]+)\s*(#.*)?$')) {
            $enabled = ($Matches[1] -ceq 'true')
        }
    }
    return $enabled
}
$DmaPorts = @()
if (Test-DmaEnabled) { $DmaPorts = @(8081) }

# ---------------------------------------------------------------- preflight checks

foreach ($port in (@(9130, 9131, 9999, 7777, 7778, 7779, 7780, 9110, 9111, 9120, 9121, 9101, 9100, 9102, 8080) + $DmaPorts + @(7700, 4880, 8888, 8889, 8890))) {
    if (Test-PortListening -Port $port) {
        Write-KLog 'ERROR' 'dev.start' ('port={0} msg="port already in use; stop the other process or run stop-all.ps1"' -f $port)
        exit 1
    }
}

Write-KLog 'INFO' 'dev.start' ('bin="{0}" config="{1}" log="{2}" separate={3} dma={4}' -f $BinDir, $ConfigDir, $LogDir, [bool]$Separate, $(if ($DmaPorts.Count -gt 0) { 'on' } else { 'off' }))
Set-Content -LiteralPath (Join-Path $PidDir 'bin-dir') -Value $BinDir -Encoding UTF8

# ---------------------------------------------------------------- host C
# quote first: order subscribes to it
Start-KunlunService -Name 'quote'
foreach ($port in @(9130, 9131)) { Wait-KunlunPort -Name 'quote' -Port $port }
Start-KunlunService -Name 'order'
Wait-KunlunPort -Name 'order' -Port 9999

# ---------------------------------------------------------------- host B
Start-KunlunService -Name 'system'
foreach ($port in @(7777, 7778, 7779, 7780)) { Wait-KunlunPort -Name 'system' -Port $port }
if ($Separate) {
    # data first: account and dispatch report their audit records to it
    Start-KunlunService -Name 'data'
    foreach ($port in @(9110, 9111)) { Wait-KunlunPort -Name 'data' -Port $port }
    # position before reply: reply copies every report to it
    Start-KunlunService -Name 'position'
    foreach ($port in @(9120, 9121)) { Wait-KunlunPort -Name 'position' -Port $port }
    Start-KunlunService -Name 'account'
    Wait-KunlunPort -Name 'account' -Port 9101
    Start-KunlunService -Name 'dispatch'
    foreach ($port in (@(9102, 8080) + $DmaPorts)) { Wait-KunlunPort -Name 'dispatch' -Port $port }
    Start-KunlunService -Name 'reply'
    Wait-KunlunPort -Name 'reply' -Port 4880
}
else {
    # The launcher starts data → position → account → dispatch → reply in order and merges their output into system.log
    foreach ($port in (@(9110, 9111, 9120, 9121, 9101, 9102, 8080) + $DmaPorts + @(4880))) { Wait-KunlunPort -Name 'system' -Port $port }
}

# ---------------------------------------------------------------- host A
Start-KunlunService -Name 'gateway'
foreach ($port in @(8888, 8889, 8890)) { Wait-KunlunPort -Name 'gateway' -Port $port }

Write-Host ''
Write-Host ('All kunlun services are running (logs: {0}\; PIDs: {1}\)' -f $LogDir, $PidDir)
Write-Host '  Internet (through gateway over TLS):'
Write-Host ('    & "{0}" --account A0010000002 --ca logs\gateway-dev-ca.pem' -f (Join-Path $BinDir 'kunlun-cli.exe'))
Write-Host '  Passwords are the ones you hashed into .env (see .env.example).'
Write-Host '  Apps from source with this gateway''s CA: .\scripts\dev\run-client.ps1 -Profile dev, .\scripts\dev\run-manager.ps1 -Profile dev'
Write-Host '  Manager (kunlun-system K24 on 7778, direct from this host or through the gateway; the first'
Write-Host '  admin''s password is the one hashed into KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH):'
Write-Host ('    & "{0}" manager --direct 127.0.0.1:7778 --user admin whoami' -f (Join-Path $BinDir 'kunlun-cli.exe'))
Write-Host '  system admin: http://127.0.0.1:7779/ready   http://127.0.0.1:7779/admin/launcher'
Write-Host '  trading-App releases (K29 on 7780, root updates\trading-app): http://127.0.0.1:7779/admin/client-update'
Write-Host '  dispatch admin: http://127.0.0.1:7700/ready   account admin: http://127.0.0.1:9100/ready'
Write-Host '  data admin: http://127.0.0.1:9111/ready   position admin: http://127.0.0.1:9121/admin/pnl?level=total'
Write-Host '  quote admin: http://127.0.0.1:9131/admin/subscriptions   http://127.0.0.1:9131/admin/schedule'
Write-Host '  Stop: .\scripts\dev\stop-all.ps1'
