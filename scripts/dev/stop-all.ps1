<#
.SYNOPSIS
    Stops kunlun services started by scripts\dev\start-all.ps1 (Windows PowerShell 5.1+), in A → B → C order.

.DESCRIPTION
    Order: gateway → (reply → dispatch → account → position → data in -Separate mode) → system → order → quote.

    Windows cannot send a catchable termination signal to a process in another console, so this script force-terminates services.
    account WAL, order journal, system range records, the data spool, and the position WAL and snapshot are designed for
    interruption at any time and recover after restart.
    For graceful shutdown (stop intake, drain, and flush to disk), run services in their own foreground terminals and press Ctrl+C.

    Force-terminating system does not terminate launcher-managed children, so the script finally terminates remaining
    kunlun-reply, kunlun-dispatch, kunlun-account, kunlun-position, and kunlun-data processes from the bin directory recorded
    by start-all.ps1.

    Forced termination sends the clients nothing before their connections close; -Announce tells them first, through
    kunlun-system announce of the local cluster (scripts\lib\announce.ps1).

.PARAMETER LogDir
    Log directory used by start-all.ps1 (default: logs; PID files are in <LogDir>\pids\).

.PARAMETER Announce
    Minutes of an announced maintenance, 1 to 10080 (default 0: no announcement). Before anything stops, announces it to
    every client and manager (maintenance_upgrade, back in that many minutes; ended when kunlun-system starts again), waits
    up to 3 s for kunlun-dispatch to acknowledge it and then for the lead ($env:KUNLUN_ANNOUNCE_LEAD_S, default 5 s). The
    CLI is kunlun-system.exe of the bin directory start-all.ps1 recorded. A kunlun-system that does not answer or a failed
    send only logs a warning; the services stop either way. No maintenance_done follows the next start-all.ps1.

.EXAMPLE
    .\scripts\dev\stop-all.ps1

.EXAMPLE
    .\scripts\dev\stop-all.ps1 -Announce 5
#>
[CmdletBinding()]
param(
    [string]$LogDir = 'logs',
    [int]$Announce = 0
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
Set-Location -LiteralPath $RepoRoot
. (Join-Path $RepoRoot 'scripts\lib\klog.ps1')
. (Join-Path $RepoRoot 'scripts\lib\announce.ps1')

if ($Announce -lt 0 -or $Announce -gt 10080) {
    Write-KLog 'ERROR' 'dev.stop' ('msg="-Announce takes 1 to 10080 minutes, or 0 for no announcement" value={0}' -f $Announce)
    exit 2
}

$PidDir = Join-Path $LogDir 'pids'
$ServiceOrder = @('gateway', 'reply', 'dispatch', 'account', 'position', 'data', 'system', 'order', 'quote')

function Stop-KunlunProcess {
    param([System.Diagnostics.Process]$Process, [string]$Name)
    try {
        Stop-Process -Id $Process.Id -Force -ErrorAction Stop
        [void]$Process.WaitForExit(10000)
        Write-KLog 'INFO' 'dev.stop' ('svc={0} pid={1} st=stopped' -f $Name, $Process.Id)
    }
    catch {
        Write-KLog 'WARN' 'dev.stop' ('svc={0} pid={1} msg="stop failed" err="{2}"' -f $Name, $Process.Id, $_.Exception.Message)
    }
}

function Stop-ByPidFile {
    param([string]$Name)
    $pidFile = Join-Path $PidDir ('{0}.pid' -f $Name)
    if (-not (Test-Path -LiteralPath $pidFile)) { return }
    $raw = Get-Content -LiteralPath $pidFile -TotalCount 1 -ErrorAction SilentlyContinue
    $procId = 0
    if ([int]::TryParse([string]$raw, [ref]$procId)) {
        $proc = Get-Process -Id $procId -ErrorAction SilentlyContinue
        if (($null -ne $proc) -and ($proc.ProcessName -eq ('kunlun-{0}' -f $Name))) {
            Stop-KunlunProcess -Process $proc -Name $Name
        }
    }
    Remove-Item -LiteralPath $pidFile -Force
}

# Terminate named services still running from the bin directory; launcher-managed children have no PID files
function Stop-ByBinDir {
    param([string[]]$Names, [string]$Level, [string]$Reason)
    if ([string]::IsNullOrEmpty($script:BinDirFull)) { return }
    foreach ($svc in $Names) {
        $procs = @(Get-Process -Name ('kunlun-{0}' -f $svc) -ErrorAction SilentlyContinue)
        foreach ($proc in $procs) {
            $path = $null
            try { $path = $proc.Path } catch { $path = $null }
            if ($path -and $path.StartsWith($script:BinDirFull, [System.StringComparison]::OrdinalIgnoreCase)) {
                Write-KLog $Level 'dev.stop' ('svc={0} pid={1} msg="{2}"' -f $svc, $proc.Id, $Reason)
                Stop-KunlunProcess -Process $proc -Name $svc
            }
        }
    }
}

$script:BinDirFull = ''
$binDirFile = Join-Path $PidDir 'bin-dir'
if (Test-Path -LiteralPath $binDirFile) {
    $binDir = (Get-Content -LiteralPath $binDirFile -TotalCount 1 -Encoding UTF8).Trim()
    $script:BinDirFull = [System.IO.Path]::GetFullPath($binDir).TrimEnd('\') + '\'
}

# Announce while the gateway still relays to the clients
if ($Announce -gt 0) {
    Send-KunlunAnnounceBeforeStop -Exe (Resolve-KunlunSystemExe -RepoRoot $RepoRoot -BinDir $script:BinDirFull -LogDir $LogDir) -Minutes $Announce
}

# Host A
Stop-ByPidFile -Name 'gateway'
# Host B: each service has a PID file in -Separate mode; in launcher mode terminate children after system
foreach ($svc in @('reply', 'dispatch', 'account', 'position', 'data')) { Stop-ByPidFile -Name $svc }
Stop-ByPidFile -Name 'system'
Stop-ByBinDir -Names @('reply', 'dispatch', 'account', 'position', 'data') -Level 'INFO' -Reason 'launcher child'
# Host C
Stop-ByPidFile -Name 'order'
Stop-ByPidFile -Name 'quote'
# Other remaining processes
Stop-ByBinDir -Names $ServiceOrder -Level 'WARN' -Reason 'leftover process'
if (Test-Path -LiteralPath $binDirFile) { Remove-Item -LiteralPath $binDirFile -Force }

Write-KLog 'INFO' 'dev.stop' 'st=done'
