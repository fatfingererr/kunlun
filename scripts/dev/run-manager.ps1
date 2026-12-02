<#
.SYNOPSIS
    Runs the manager App from source with the connection of a profile: stages connection.env and the CA next to the executable, then cargo tauri dev or a release build (Windows PowerShell 5.1+).

.DESCRIPTION
    The manager App reads its connection from connection.env next to its executable and the CA certificate
    from certs\ca.pem there (KUNLUN_TLS_CA of connection.env). cargo puts no such file into the target
    directory, so this script stages them first:

      <exe dir>\connection.env   one header line naming the profile and the file, then the connection file
      <exe dir>\certs\ca.pem     the profile's CA certificate

    <exe dir> is $env:CARGO_TARGET_DIR (relative to apps\kunlun-manager-app\src-tauri, where cargo runs), or
    apps\kunlun-manager-app\src-tauri\target, followed by \debug, or \release with -Release. Both files are
    replaced at every run; once staged, a plain cargo tauri dev uses them too, until another profile is staged.

    Steps:
      1. The connection file: configs\app-connection\<profile>.env (shared with the trading App), or
         -ConnectionFile, for example one with KUNLUN_MANAGER_DIRECT_ADDR=127.0.0.1:7778 for a direct
         connection. It must have a valid KUNLUN_GATEWAY_ADDR; a public gateway address in a file that git
         tracks is refused.
      2. The CA certificate: -Ca; else dev takes logs\gateway-dev-ca.pem of the local cluster (start-all.ps1
         writes a new one at every gateway start, so run this script again after a restart of the cluster),
         release takes $env:KUNLUN_RELEASE_CA, else ReleaseCa of scripts\dev\release.local.ps1, else
         kunlun-ca\ca.pem in the user's home directory. It must exist, hold certificates and no private key,
         and every certificate must be a CA; release also refuses an expired CA and one with fewer than 30 days
         left (unless -AllowExpiringCa).
      3. Stages the two files and logs the profile, the file, the address and the CA (subject, end of
         validity in UTC and UTC+08:00, days left, SHA-256 fingerprint).
      4. Unless -NoRun, in apps\kunlun-manager-app (whose node_modules must exist: pnpm install):
           without -Release  cargo tauri dev [-- -- <App arguments>]: the window with hot reload
           with -Release     cargo tauri build --no-bundle, then starts <exe dir>\kunlun-manager-app.exe with
                             the App arguments and returns
         and returns the exit code of cargo.

    -Release with -Profile dev makes the release build's connection.env point at the local gateway; the
    script warns about it.

    App arguments: everything after --, and any argument the script does not know, goes to the App, for
    example -- --env-file D:\tmp\manager.env (powershell.exe -File refuses a bare --; leave it out there).

    The manager App runs on Windows only; run-manager.sh under Git Bash hands its arguments to this script.

    Exit codes: 0 success (with -NoRun, or once the release build has started), otherwise the exit code of
    cargo; 2 invalid options or inputs (nothing is staged).

.PARAMETER Profile
    Connection profile: dev (default; the local cluster of start-all.ps1) or release.

.PARAMETER Release
    Builds the release executable without the installer (cargo tauri build --no-bundle) and starts it,
    instead of cargo tauri dev.

.PARAMETER Ca
    CA certificate (PEM) to stage instead of the profile's.

.PARAMETER ConnectionFile
    Connection file to stage instead of configs\app-connection\<profile>.env; the profile still decides the
    CA source and its checks.

.PARAMETER AllowExpiringCa
    Accepts a release CA with fewer than 30 days left (a warning instead of a refusal).

.PARAMETER NoRun
    Stages the files only and prints the command.

.PARAMETER Help
    Shows this help (also -h or --help).

.PARAMETER ExtraArgs
    Arguments for the App: everything after -- and every argument the script does not know.

.EXAMPLE
    .\scripts\dev\run-manager.ps1

.EXAMPLE
    .\scripts\dev\run-manager.ps1 -Profile release -Release

.EXAMPLE
    .\scripts\dev\run-manager.ps1 -Profile release -Ca <ca-dir>\ca.pem -NoRun
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string]$Profile = 'dev',
    [switch]$Release,
    [string]$Ca = '',
    [string]$ConnectionFile = '',
    [switch]$AllowExpiringCa,
    [switch]$NoRun,
    [Alias('h')][switch]$Help,
    [Parameter(ValueFromRemainingArguments = $true, DontShow = $true)][string[]]$ExtraArgs
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
. (Join-Path $RepoRoot 'scripts\lib\klog.ps1')
. (Join-Path $PSScriptRoot 'app-connection.ps1')

$AppDir = Join-Path $RepoRoot 'apps\kunlun-manager-app'
$TauriDir = Join-Path $AppDir 'src-tauri'
$ExeName = 'kunlun-manager-app.exe'

function Exit-Run {
    param([int]$Code, [string]$Namespace, [string]$Message)
    Write-KLog 'ERROR' $Namespace $Message
    exit $Code
}

# A path relative to the repository root when it lies inside it
function Get-ShownPath {
    param([string]$Path)
    $root = $RepoRoot.TrimEnd('\') + '\'
    if ($Path.StartsWith($root, [StringComparison]::OrdinalIgnoreCase)) { return $Path.Substring($root.Length) }
    return $Path
}

# One command-line argument for Start-Process, quoted when it holds a blank or a quote
function Format-ProcessArg {
    param([string]$Arg)
    if ($Arg -ne '' -and $Arg -notmatch '[\s"]') { return $Arg }
    return '"' + ($Arg -replace '(\\*)"', '$1$1\"' -replace '(\\+)\z', '$1$1') + '"'
}

# ---------------------------------------------------------------- options
$appArgs = @()
$showHelp = [bool]$Help
if ($null -ne $ExtraArgs) {
    foreach ($a in $ExtraArgs) {
        if ($a -eq '--help') { $showHelp = $true } else { $appArgs += $a }
    }
}
if ($showHelp) {
    Get-Help -Name $PSCommandPath -Detailed | Out-String -Width 120
    exit 0
}
if ($env:OS -ne 'Windows_NT') { Exit-Run 2 'run.args' 'msg="the manager App runs on Windows only"' }
if (@('dev', 'release') -cnotcontains $Profile) {
    Exit-Run 2 'run.args' ('msg="-Profile must be dev or release" value="{0}"' -f $Profile)
}

# ---------------------------------------------------------------- connection file
if ($ConnectionFile) { $connFile = ConvertTo-AppConnectionFullPath $ConnectionFile }
else { $connFile = Get-AppConnectionProfilePath -RepoRoot $RepoRoot -ProfileName $Profile }
$conn = Test-AppConnectionFile -Path $connFile
if (-not $conn.Ok) { Exit-Run 2 'run.connection' ('msg="{0}" file="{1}"' -f $conn.Problem, $connFile) }
foreach ($w in $conn.Warnings) { Write-KLog 'WARN' 'run.connection' ('msg="{0}" file="{1}"' -f $w, $connFile) }
$guard = Test-AppConnectionTrackedPublicAddress -Path $connFile -HostName $conn.HostName
if ($guard.Problem) { Exit-Run 2 'run.connection' ('msg="{0}" file="{1}"' -f $guard.Problem, $connFile) }
if ($guard.Warning) { Write-KLog 'WARN' 'run.connection' ('msg="{0}"' -f $guard.Warning) }

# ---------------------------------------------------------------- CA
$caSource = Resolve-AppConnectionCaSource -RepoRoot $RepoRoot -ProfileName $Profile -Ca $Ca
$caCheck = Test-AppConnectionCa -Path $caSource.Path -ProfileName $Profile -AllowExpiringCa:$AllowExpiringCa
if (-not $caCheck.Ok) {
    $msg = $caCheck.Problem
    if ($caSource.Origin -eq 'dev_gateway' -and -not (Test-Path -LiteralPath $caSource.Path)) {
        $msg += '; start the local cluster with start-all.ps1 first (its gateway writes this file at every start)'
    }
    elseif ($caSource.Origin -ne 'argument' -and -not (Test-Path -LiteralPath $caSource.Path)) {
        $msg += '; pass -Ca <ca.pem> or set ReleaseCa in scripts\dev\release.local.ps1'
    }
    Exit-Run 2 'run.ca' ('msg="{0}" path="{1}" source={2}' -f $msg, $caSource.Path, $caSource.Origin)
}
foreach ($w in $caCheck.Warnings) { Write-KLog 'WARN' 'run.ca' ('msg="{0}"' -f $w) }

# ---------------------------------------------------------------- stage
$targetDir = $env:CARGO_TARGET_DIR
if ([string]::IsNullOrEmpty($targetDir)) { $targetDir = Join-Path $TauriDir 'target' }
elseif (-not [System.IO.Path]::IsPathRooted($targetDir)) { $targetDir = Join-Path $TauriDir $targetDir }
$buildProfile = 'debug'
if ($Release) { $buildProfile = 'release' }
$exeDir = [System.IO.Path]::GetFullPath((Join-Path $targetDir $buildProfile))
$stamp = [DateTimeOffset]::Now.ToString('yyyy-MM-ddTHH:mm:sszzz', [Globalization.CultureInfo]::InvariantCulture)
$header = 'staged by run-manager -Profile {0} from {1} at {2}; replaced at every run' -f $Profile, (Get-ShownPath $connFile), $stamp
Write-AppConnectionStage -ExeDir $exeDir -ConnectionFile $connFile -CaPath $caSource.Path -Header $header

$backup = $conn.BackupPorts
if (-not $backup) { $backup = 'default' }
Write-KLog 'INFO' 'run.connection' ('profile={0} file="{1}" sha256={2} addr={3} backup_ports={4}' -f $Profile, (Get-ShownPath $connFile), $conn.Sha256, $conn.Addr, $backup)
Write-KLog 'INFO' 'run.ca' ('{0} source={1}' -f $caCheck.Summary, $caSource.Origin)
Write-KLog 'INFO' 'run.stage' ('exe_dir="{0}" files="connection.env,certs\ca.pem"' -f $exeDir)
if ($Release -and $Profile -ceq 'dev') {
    Write-KLog 'WARN' 'run.stage' ('msg="{0} now points at the local gateway: the release build started from there connects to it until the release profile is staged again"' -f (Join-Path $exeDir 'connection.env'))
}

# ---------------------------------------------------------------- run
if ($Release) { $cargoArgs = @('tauri', 'build', '--no-bundle') }
else {
    $cargoArgs = @('tauri', 'dev')
    if ($appArgs.Count -gt 0) { $cargoArgs += @('--', '--') + $appArgs }
}
if ($NoRun) {
    $next = 'cd {0}; cargo {1}' -f (Get-ShownPath $AppDir), ($cargoArgs -join ' ')
    if ($Release) { $next += '; ' + (Join-Path $exeDir $ExeName) + ' ' + ($appArgs -join ' ') }
    Write-KLog 'INFO' 'run.next' ('msg="staged; run the App with" cmd="{0}"' -f $next.TrimEnd())
    exit 0
}
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { Exit-Run 2 'run.cargo' 'msg="cargo not found; install Rust"' }
if (-not (Test-Path -LiteralPath (Join-Path $AppDir 'node_modules') -PathType Container)) {
    Exit-Run 2 'run.cargo' ('msg="the window needs its npm packages; run pnpm install in {0} first"' -f $AppDir)
}
Write-KLog 'INFO' 'run.cargo' ('cmd="cargo {0}" dir="{1}"' -f ($cargoArgs -join ' '), $AppDir)
Push-Location -LiteralPath $AppDir
try {
    $ErrorActionPreference = 'Continue'
    & cargo @cargoArgs
    $code = $LASTEXITCODE
}
finally {
    Pop-Location
}
if ($code -ne 0 -or -not $Release) { exit $code }

$exe = Join-Path $exeDir $ExeName
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { Exit-Run 2 'run.start' ('msg="the release executable was not built" path="{0}"' -f $exe) }
$startArgs = @{ FilePath = $exe; WorkingDirectory = $exeDir }
if ($appArgs.Count -gt 0) { $startArgs.ArgumentList = (($appArgs | ForEach-Object { Format-ProcessArg $_ }) -join ' ') }
$proc = Start-Process @startArgs -PassThru
Write-KLog 'INFO' 'run.start' ('pid={0} exe="{1}"' -f $proc.Id, $exe)
exit 0
