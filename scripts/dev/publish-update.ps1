<#
.SYNOPSIS
    Builds, signs and uploads a release of the trading App for its online update (Windows PowerShell 5.1+).

.DESCRIPTION
    A release goes out in two separate runs:

      -Build   builds the Windows and macOS version directories of the tag v<version>, signs them and
               verifies them on this machine. The result stays here: no App sees it yet.
      -Upload  places the signed version directories into the update root of one target environment and
               makes its kunlun-system rescan. From then on every App of that environment that checks
               for updates is offered the version. Uploading is the release decision, so it never runs
               together with -Build.

    -Build runs these steps in this order; -Step picks some of them, and each one can run again on its own:

      checks   -Version equals [workspace.package] version of Cargo.toml and check-versions.ps1 passes;
               git status --porcelain is empty; the tag v<version> exists and points to HEAD; origin has
               the tag on the same commit (git ls-remote), so the Mac builds the same source;
               apps\kunlun-trading-app\update-keys\update.pub exists (a missing update-backup.pub and a
               missing release-notes\<version>.json only warn); the release connection profile
               (configs\app-connection\release.env, git-ignored, made from release.env.example) has a valid
               gateway address that is not a public address tracked by git; the CA certificate
               (-Ca, else $env:KUNLUN_RELEASE_CA, else ReleaseCa of the release settings, else
               kunlun-ca\ca.pem in the user's home directory) exists, holds no private key, holds only CA
               certificates, is valid now and for at least 30 more days (-AllowExpiringCa accepts fewer).
      windows  pack-client.ps1 -Profile release -Ca <CA> -UpdateLayout <LayoutDir> -OutDir <parent of
               LayoutDir>, with -NotesFile apps\kunlun-trading-app\package\release-notes\<version>.json
               when that file exists. It writes the package directory and its zip (the version directory
               plus certs\ca.pem) next to <LayoutDir> and the unsigned <LayoutDir>\windows\<version>\
               (connection.env, no CA). Refused while a kunlun-trading-app runs from the release directory
               of the build's target directory, whose executable it would have to replace.
      mac      Over ssh on the build Mac (-MacHost, else MacHost of the release settings): refuses a
               ~/kunlun that git status --porcelain does not show clean (it is a build-only clone and is
               never cleaned automatically); git fetch --tags;
               the Mac's tag must be the same commit as here; git checkout --detach v<version>; rustup
               target list --installed must hold aarch64-apple-darwin and x86_64-apple-darwin; scp copies
               the CA certificate (the public ca.pem only, never a key) to ~/kunlun-ca/ca.pem there and the
               release connection profile of this machine to ~/kunlun/configs/app-connection/release.env
               (git-ignored, so the tag does not carry it and the clone stays clean); bash
               scripts/dev/pack-client.sh --profile release --ca ~/kunlun-ca/ca.pem --universal
               --update-layout ~/dist/updates [--notes-file ...]; smoke test: lipo -info names arm64 and
               x86_64, and ./kunlun-trading-app --version and arch -x86_64 ./kunlun-trading-app --version
               both print the version; shows the size of ~/kunlun/target and the free disk space; checks
               out the branch or commit it found again, also after a failure. Then scp -r copies
               ~/dist/updates/macos/<version> into <LayoutDir>\macos\<version> (through
               .incoming-<version>, replacing an older copy) and the package's .tar.gz next to the Windows
               zip, and checks them: the version directory holds no .pem and no .env file; the .tar.gz
               holds certs/ca.pem with the fingerprints of the CA sent; its connection.env is byte for byte
               the one of the Windows version directory.
      sign     kunlun-secret sign-update --key <KeyFile> with every version directory of the build at
               once, so the key's password is asked once. Older signatures are replaced.
      verify   kunlun-secret verify-update with every public key of apps\kunlun-trading-app\update-keys\
               (or -PubFile) on every version directory, which is the check the App makes; every
               manifest must name the version and its platform, and all of them the same commit; every
               version directory holds connection.env, listed in its manifest, and no .pem or .env file;
               the connection.env of all of them is the same. Success means the build is ready to upload.
               The step also names the Windows zip that holds the same files plus certs\ca.pem, the one to
               hand out by hand, with the fingerprint of its CA.

    -SkipMac leaves the mac step out and the macOS directory out of sign and verify, for a Windows-only
    release; the macOS directory can follow later with -Step mac,sign,verify.

    Updates never carry a CA certificate: the version directories hold connection.env (where the Apps connect
    and where they look for the CA) but no certs\ca.pem. The CA reaches users only in the packages handed out by
    hand (the Windows zip and the macOS .tar.gz), so a release built with -Ca for the CA the gateway uses now
    changes nothing for installed Apps.

    -Upload works through these phases for every platform of -Platform, and stops before anything is
    copied when one of the checks fails:

      1. <LayoutDir>\<platform>\<version> exists, its manifest names the version and the platform and is
         signed, verify-update passes, it holds connection.env and no .pem or .env file, and its commit
         carries no -dirty suffix (pack-client -AllowUntagged makes such trial builds; the local target
         accepts them with a warning).
      2. GET /admin/client-update of the target's kunlun-system shows the newest version it offers per
         platform next to the version to upload. Refused when the version is not newer, when its
         directory already exists in the update root (withdrawn versions included), or when the target
         does not serve the platform. Then the operator types the version to confirm; -Yes skips the
         question for scripted use.
      3. mkdir -p <root>/<platform>; an .incoming-<version> left by an interrupted upload is removed;
         the version directory is copied to <root>/<platform>/.incoming-<version>, a name kunlun-system
         ignores, and renamed to <version> without ever replacing a directory (mv -n -T).
      4. POST /admin/client-update/rescan; every uploaded platform's latest must be the version, otherwise
         the reason kunlun-system gives for skipping the directory is shown and the run fails.
      5. With -Announce, once the version is offered: kunlun-system announce send --code
         app_release_available --param version=<version> --audience clients on the target's host (over
         ssh in its repository for an ssh target), an instant notice to the trading clients online at that
         moment.
         A kunlun-system that does not answer or a refused send only warns: the release is in place
         either way.

    Targets (-Target, required with -Upload):

      <name>  a target of the release settings (scripts\dev\release.local.ps1, git-ignored, template
              release.local.ps1.example; scripts\lib\release-local.ps1 describes the keys): its SshHost over
              ssh and scp; its Root, for example ~/kunlun/updates/trading-app (kunlun-system's
              [client_update] root under start-proxy-host.sh); its Admin, http://127.0.0.1:7779 on that host
              by default, called there with curl because the admin interface listens on loopback only; the
              announcement CLI <Repo>/target/release/kunlun-system.
      local   this machine; root updates\trading-app in the repository (the root of a start-all cluster),
              or -LocalRoot; admin http://127.0.0.1:7779. For trying an update against a single-host
              cluster first. A cluster that does not answer only warns: the latest version is then read
              from the root directory, and the rescan is left to the cluster's next start.

    kunlun-secret runs from a release build: cargo build --release --locked -p kunlun-secret, in
    $env:CARGO_TARGET_DIR when it is set, otherwise in target\ of the repository.

    -DryRun prints every command that builds, copies, signs or contacts another host (git fetch and
    ls-remote, pack-client, ssh, scp, sign-update, rescan) instead of running it, and still runs the
    local read-only checks (git status and tags, versions, files, the connection profile and the CA
    certificate, manifests, verify-update, which may build kunlun-secret, and the local target's admin
    interface). A failed check is reported and the dry run goes on; it then ends with exit code 1, where a
    real run stops at the first failure.

    A failure names the step or phase that failed and the command that runs the rest again.

    Exit codes: 0 success; 1 a step failed, or -DryRun found a problem; 2 invalid options.

.PARAMETER Version
    Version to release, MAJOR.MINOR.PATCH without leading zeros (for example 0.0.2). Required.

.PARAMETER Build
    Builds, signs and verifies the release on this machine (see -Step).

.PARAMETER Upload
    Uploads the signed release to -Target.

.PARAMETER Step
    With -Build: the steps to run, comma-separated, from checks, windows, mac, sign, verify, or all (the
    default). They always run in that order.

.PARAMETER SkipMac
    With -Build: leaves out the mac step and the macOS version directory.

.PARAMETER MacHost
    With -Build: user@host of the macOS build host of the mac step (default: MacHost of the release settings).

.PARAMETER MacSkipTests
    With -Build: the mac step passes --skip-tests to pack-client.sh, which then builds without running
    cargo test on the Mac. For a tag whose tests passed on Windows when only a Mac-specific timing in a
    test fails; the smoke tests of the built executables still run.

.PARAMETER Ca
    With -Build: the gateway CA certificate (public PEM) of the packages handed out by hand, Windows and macOS
    alike (default: $env:KUNLUN_RELEASE_CA, else ReleaseCa of the release settings, else kunlun-ca\ca.pem in the
    user's home directory). Pass the CA the gateway uses at the time of the release, for example the previous CA
    until the switch to a new one.

.PARAMETER AllowExpiringCa
    With -Build: accepts a -Ca with fewer than 30 days left (passed on to pack-client on Windows and on the Mac).

.PARAMETER KeyFile
    With -Build: the secret update signing key (default: KeyFile of the release settings); the sign step needs
    one.

.PARAMETER PasswordStdin
    With -Build: the sign step reads the key's password as one line from standard input instead of the
    terminal, for scripted use; refused when standard input is a terminal.

.PARAMETER Target
    With -Upload, required: the target environment, local or a target of the release settings.

.PARAMETER Platform
    With -Upload: the platforms to upload, comma-separated, windows and macos (the default: both).

.PARAMETER Yes
    With -Upload: uploads without asking to type the version.

.PARAMETER Announce
    With -Upload: once the version is offered, announces it to the trading clients online on the target
    (app_release_available, phase 5). Off by default.

.PARAMETER LayoutDir
    Root of the release's version directories (default dist\updates in the repository). -Build writes
    <LayoutDir>\<platform>\<version>\ and the packages into the parent of <LayoutDir>.

.PARAMETER PubFile
    Public keys for verify-update, comma-separated (default: every .pub file of
    apps\kunlun-trading-app\update-keys\).

.PARAMETER LocalRoot
    With -Upload -Target local: the update root (default updates\trading-app in the repository).

.PARAMETER AdminJson
    With -Upload -DryRun: a saved answer of GET /admin/client-update used instead of asking the target,
    for rehearsing an upload offline.

.PARAMETER DryRun
    Prints the commands instead of running them; see the description.

.PARAMETER Help
    Shows this help (also -h or --help).

.PARAMETER ExtraArgs
    Receives --help; any other unrecognized argument stops the script with exit code 2.

.EXAMPLE
    .\scripts\dev\publish-update.ps1 -Version 0.0.2 -Build

.EXAMPLE
    .\scripts\dev\publish-update.ps1 -Version 0.0.5 -Build -Ca <ca-dir>\ca.pem

.EXAMPLE
    .\scripts\dev\publish-update.ps1 -Version 0.0.2 -Build -Step sign,verify

.EXAMPLE
    .\scripts\dev\publish-update.ps1 -Version 0.0.2 -Upload -Target local

.EXAMPLE
    .\scripts\dev\publish-update.ps1 -Version 0.0.2 -Upload -Target prod -Platform windows

.EXAMPLE
    .\scripts\dev\publish-update.ps1 -Version 0.0.2 -Upload -Target prod -Announce
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string]$Version = '',
    [switch]$Build,
    [switch]$Upload,
    [string[]]$Step = @(),
    [switch]$SkipMac,
    [string]$MacHost = '',
    [switch]$MacSkipTests,
    [string]$Ca = '',
    [switch]$AllowExpiringCa,
    [string]$KeyFile = '',
    [switch]$PasswordStdin,
    [string]$Target = '',
    [string[]]$Platform = @(),
    [switch]$Yes,
    [switch]$Announce,
    [string]$LayoutDir = '',
    [string[]]$PubFile = @(),
    [string]$LocalRoot = '',
    [string]$AdminJson = '',
    [switch]$DryRun,
    [Alias('h')][switch]$Help,
    [Parameter(ValueFromRemainingArguments = $true, DontShow = $true)][string[]]$ExtraArgs
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
. (Join-Path $RepoRoot 'scripts\lib\klog.ps1')
. (Join-Path $RepoRoot 'scripts\lib\announce.ps1')
. (Join-Path $PSScriptRoot 'app-connection.ps1')
. (Join-Path $RepoRoot 'scripts\lib\remap-paths.ps1')

# ---------------------------------------------------------------- environments
# Upload targets: one row per environment whose kunlun-system serves trading-App releases: local, and the targets
# of the release settings (scripts\dev\release.local.ps1, read by scripts\lib\release-local.ps1).
#   Transport  ssh: commands run on SshHost, files go there with scp; local: this machine
#   Root       [client_update] root of that kunlun-system; ~/ is the ssh user's home directory, a
#              relative local root is relative to the repository
#   Admin      kunlun-system's administration interface, as seen on that host
#   AllowDirty whether trial builds (commit with -dirty) may go there
#   Repo       ssh: the repository whose target/release/kunlun-system sends -Announce, relative to the
#              ssh user's home directory (local: the kunlun-system.exe of the local cluster)
$UploadTargets = [ordered]@{
    'local' = @{ Transport = 'local'; SshHost = ''; Root = 'updates\trading-app'; Admin = 'http://127.0.0.1:7779'; AllowDirty = $true; Repo = '' }
}
try {
    $ReleaseLocal = Get-KunlunReleaseLocal -RepoRoot $RepoRoot
    $releaseTargets = Get-KunlunReleaseTargets $ReleaseLocal
}
catch {
    Write-KLog 'ERROR' 'publish.args' ('msg="{0}"' -f $_.Exception.Message)
    exit 2
}
foreach ($name in @($releaseTargets.Keys)) { $UploadTargets[$name] = $releaseTargets[$name] }
# The Mac that builds the macOS release ($MacHost: -MacHost, else MacHost of the release settings): a build-only
# clone of the repository and the layout pack-client.sh writes, both relative to the ssh user's home directory
$MacRepo = 'kunlun'
$MacLayout = 'dist/updates'
$MacTriples = @('aarch64-apple-darwin', 'x86_64-apple-darwin')
$MacPackageTarget = 'universal-apple-darwin'
# Where the CA certificate of the packages goes on the Mac (the public ca.pem only), relative to the ssh user's home
$MacCaPath = 'kunlun-ca/ca.pem'
# Where the release connection profile goes on the Mac, relative to the ssh user's home: the place
# pack-client.sh --profile release reads it from (git-ignored, so it never reaches the tag)
$MacProfilePath = $MacRepo + '/configs/app-connection/release.env'
# ssh never asks for a password or a host key here: a missing key or an unknown host fails at once; the
# keep-alive holds the session open through long silent stretches of the Mac build
$SshOptions = @('-o', 'BatchMode=yes', '-o', 'ConnectTimeout=20', '-o', 'ServerAliveInterval=30')

$KeysDir = Join-Path $RepoRoot 'apps\kunlun-trading-app\update-keys'
$NotesDir = Join-Path $RepoRoot 'apps\kunlun-trading-app\package\release-notes'
$ManifestName = 'update-manifest.json'
$SignatureName = 'update-manifest.json.minisig'
$AllSteps = @('checks', 'windows', 'mac', 'sign', 'verify')
$AllPlatforms = @('windows', 'macos')
$Utf8NoBom = New-Object System.Text.UTF8Encoding -ArgumentList $false

$script:Problems = 0
$script:Ns = 'publish'
$script:SecretExe = ''
$script:Placed = @()
$script:CaFull = ''
$script:CaOrigin = ''
$script:Offered = $false

# ---------------------------------------------------------------- helpers
# Stops the run with the message; with -DryRun only reports it, counts it, and lets the dry run go on
function Stop-Publish {
    param([string]$Message)
    if ($DryRun) {
        Write-KLog 'ERROR' $script:Ns ('msg="{0}" dry_run="a real run stops here"' -f $Message)
        $script:Problems++
        return
    }
    $e = New-Object System.Exception -ArgumentList $Message
    $e.Data['publish'] = $true
    throw $e
}

function Resolve-UserPath {
    param([string]$Path)
    return [System.IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path))
}

# Comma-separated values of a parameter: powershell -File passes "a,b" as one string
function Split-List {
    param([string[]]$Values)
    $out = @()
    foreach ($v in $Values) {
        foreach ($part in ([string]$v).Split(',')) {
            $p = $part.Trim()
            if ($p) { $out += $p }
        }
    }
    return , $out
}

# Strict MAJOR.MINOR.PATCH: three decimal numbers up to 4294967295 without leading zeros
function Test-StrictVersion {
    param([string]$Value)
    if ($Value -cnotmatch '^(0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})\z') { return $false }
    foreach ($part in $Value.Split('.')) {
        if ([long]$part -gt [long][uint32]::MaxValue) { return $false }
    }
    return $true
}

# Negative, zero or positive as strict version $A is older than, equal to or newer than $B
function Compare-StrictVersion {
    param([string]$A, [string]$B)
    $pa = $A.Split('.')
    $pb = $B.Split('.')
    for ($i = 0; $i -lt 3; $i++) {
        $d = ([long]$pa[$i]).CompareTo([long]$pb[$i])
        if ($d -ne 0) { return $d }
    }
    return 0
}

# One argument as it would be typed in PowerShell
function Format-Arg {
    param([string]$Arg)
    if ($Arg -eq '' -or $Arg -match '[\s;&|<>(){}$`'',]' -or $Arg.StartsWith('@')) { return '"' + $Arg + '"' }
    return $Arg
}

function Show-DryRun {
    param([string]$Exe, [string[]]$Arguments, [string]$WorkDir = '')
    $line = $Exe
    if ($Arguments.Count -gt 0) { $line += ' ' + (($Arguments | ForEach-Object { Format-Arg $_ }) -join ' ') }
    if ($WorkDir) { $line = 'cd {0}; {1}' -f (Format-Arg $WorkDir), $line }
    Write-Host ('  dry-run> {0}' -f $line) -ForegroundColor Cyan
}

# Runs an executable with its output on the console; returns the exit code (0 under -DryRun, which prints
# the command instead). $Stdin, when given, is written to its standard input as one line; without it the
# executable reads the console, so a password prompt works. $Stdin is untyped on purpose: a [string]
# parameter turns $null into an empty string, which would redirect the standard input.
function Invoke-Native {
    param([string]$Exe, [string[]]$Arguments, [string]$WorkDir = '', $Stdin = $null, [switch]$Always)
    if ($DryRun -and -not $Always) {
        Show-DryRun $Exe $Arguments $WorkDir
        return 0
    }
    if (-not (Get-Command $Exe -ErrorAction SilentlyContinue)) {
        Write-KLog 'ERROR' $script:Ns ('msg="{0} not found"' -f $Exe)
        return 127
    }
    $ErrorActionPreference = 'Continue'
    if ($WorkDir) { Push-Location -LiteralPath $WorkDir }
    $savedEncoding = $OutputEncoding
    try {
        if ($null -ne $Stdin) {
            $OutputEncoding = $Utf8NoBom
            $Stdin | & $Exe @Arguments | Out-Host
        }
        else {
            & $Exe @Arguments | Out-Host
        }
        return $LASTEXITCODE
    }
    finally {
        $OutputEncoding = $savedEncoding
        if ($WorkDir) { Pop-Location }
    }
}

# Runs an executable and returns Code and Lines (its standard output, read as UTF-8); its error output goes
# to the console. Under -DryRun the command is printed and Code is 0 with no lines, unless -Always.
function Invoke-Capture {
    param([string]$Exe, [string[]]$Arguments, [switch]$Always, [switch]$Quiet)
    if ($DryRun -and -not $Always) {
        Show-DryRun $Exe $Arguments
        return @{ Code = 0; Lines = @(); DryRun = $true }
    }
    if (-not (Get-Command $Exe -ErrorAction SilentlyContinue)) {
        Write-KLog 'ERROR' $script:Ns ('msg="{0} not found"' -f $Exe)
        return @{ Code = 127; Lines = @(); DryRun = $false }
    }
    $ErrorActionPreference = 'Continue'
    $savedConsole = $null
    try { $savedConsole = [Console]::OutputEncoding; [Console]::OutputEncoding = $Utf8NoBom } catch { $savedConsole = $null }
    try {
        if ($Quiet) { $out = @(& $Exe @Arguments 2>$null) } else { $out = @(& $Exe @Arguments) }
        $code = $LASTEXITCODE
    }
    finally {
        if ($null -ne $savedConsole) { try { [Console]::OutputEncoding = $savedConsole } catch { } }
    }
    return @{ Code = $code; Lines = @($out | ForEach-Object { [string]$_ }); DryRun = $false }
}

# git in the repository; read-only commands run under -DryRun too
function Invoke-Git {
    param([string[]]$GitArgs, [switch]$Always)
    return Invoke-Capture -Exe 'git' -Arguments (@('-C', $RepoRoot) + $GitArgs) -Always:$Always -Quiet
}

# A command on an ssh host; the command uses single quotes only, never double quotes
function Invoke-Remote {
    param([string]$SshHost, [string]$Command, [switch]$Stream)
    $sshArgs = $SshOptions + @($SshHost, $Command)
    if ($Stream) { return @{ Code = (Invoke-Native -Exe 'ssh' -Arguments $sshArgs); Lines = @() } }
    return Invoke-Capture -Exe 'ssh' -Arguments $sshArgs
}

# A path for remote commands and scp: ~/x becomes x, relative to the ssh user's home directory
function ConvertTo-RemotePath {
    param([string]$Path)
    if ($Path.StartsWith('~/')) { return $Path.Substring(2) }
    return $Path
}

function Get-CargoTargetDir {
    $dir = $env:CARGO_TARGET_DIR
    if ([string]::IsNullOrEmpty($dir)) { return (Join-Path $RepoRoot 'target') }
    if ([System.IO.Path]::IsPathRooted($dir)) { return [System.IO.Path]::GetFullPath($dir) }
    return [System.IO.Path]::GetFullPath((Join-Path $RepoRoot $dir))
}

# The release build of kunlun-secret, built on first use. -ForCheck builds it under -DryRun too, for the
# read-only verify-update.
function Get-KunlunSecret {
    param([switch]$ForCheck)
    if ($script:SecretExe) { return $script:SecretExe }
    $exe = Join-Path (Get-CargoTargetDir) 'release\kunlun-secret.exe'
    $cargoArgs = @('build', '--release', '--locked', '-p', 'kunlun-secret')
    if ($DryRun -and -not $ForCheck) {
        Show-DryRun 'cargo' $cargoArgs $RepoRoot
        $script:SecretExe = $exe
        return $exe
    }
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { Stop-Publish 'cargo not found; kunlun-secret is built from the repository'; return $exe }
    Write-KLog 'INFO' 'publish.tool' 'msg="building kunlun-secret (release)"'
    # The same flags as the release builds of pack-client.ps1 in the same target directory (scripts\lib\remap-paths.ps1)
    $savedRustflags = $env:CARGO_ENCODED_RUSTFLAGS
    try {
        $env:CARGO_ENCODED_RUSTFLAGS = Get-KunlunRemapRustflags -RepoRoot $RepoRoot
        $code = Invoke-Native -Exe 'cargo' -Arguments $cargoArgs -WorkDir $RepoRoot -Always
    }
    finally {
        $env:CARGO_ENCODED_RUSTFLAGS = $savedRustflags
    }
    if ($code -ne 0) { Stop-Publish ('cargo build -p kunlun-secret failed (exit {0})' -f $code); return $exe }
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { Stop-Publish ('kunlun-secret not found after the build: {0}' -f $exe); return $exe }
    $script:SecretExe = $exe
    return $exe
}

# Public keys for verify-update: -PubFile, or every .pub of the App's update-keys folder
function Get-PubFiles {
    if ($script:PubList.Count -gt 0) { return , $script:PubList }
    $found = @()
    if (Test-Path -LiteralPath $KeysDir -PathType Container) {
        $found = @(Get-ChildItem -LiteralPath $KeysDir -Filter '*.pub' -File | Sort-Object Name | ForEach-Object { $_.FullName })
    }
    return , $found
}

# Runs verify-update on the directories; returns whether it passed
function Test-Signed {
    param([string[]]$Dirs, [switch]$ForCheck)
    $pubs = Get-PubFiles
    if ($pubs.Count -eq 0) {
        Stop-Publish ('no public key: {0} has no .pub file; add update.pub there or pass -PubFile' -f $KeysDir)
        return $false
    }
    $secret = Get-KunlunSecret -ForCheck:$ForCheck
    $verifyArgs = @('verify-update')
    foreach ($p in $pubs) { $verifyArgs += @('--pub', $p) }
    $verifyArgs += $Dirs
    $code = Invoke-Native -Exe $secret -Arguments $verifyArgs -Always:$ForCheck
    if ($code -ne 0) {
        Stop-Publish ('verify-update failed (exit {0}): a directory is unsigned, signed with another key, or changed after signing; see above' -f $code)
        return $false
    }
    return $true
}

# Property of a parsed JSON object; $null when it is missing
function Get-JsonValue {
    param($Object, [string]$Name)
    if ($null -eq $Object) { return $null }
    $prop = $Object.PSObject.Properties[$Name]
    if ($null -eq $prop) { return $null }
    return $prop.Value
}

# The parsed update-manifest.json of a version directory; $null when it is missing or does not parse
function Read-Manifest {
    param([string]$Dir)
    $path = Join-Path $Dir $ManifestName
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { return $null }
    try { return ([System.IO.File]::ReadAllText($path, $Utf8NoBom) | ConvertFrom-Json) }
    catch { return $null }
}

# Why the manifest of $Dir does not describe $Platform $Version; '' when it does
function Get-ManifestProblem {
    param([string]$Dir, [string]$PlatformName)
    $m = Read-Manifest $Dir
    if ($null -eq $m) { return ('{0} is missing or not JSON in {1}' -f $ManifestName, $Dir) }
    $mv = [string](Get-JsonValue $m 'version')
    $mp = [string](Get-JsonValue $m 'platform')
    if ($mv -cne $Version) { return ('the manifest of {0} names version {1}, not {2}' -f $Dir, $mv, $Version) }
    if ($mp -cne $PlatformName) { return ('the manifest of {0} names platform {1}, not {2}' -f $Dir, $mp, $PlatformName) }
    return ''
}

# The kunlun-system release catalog from the text of GET /admin/client-update; $null when it does not parse
function ConvertFrom-Catalog {
    param([string]$Text, [string]$Source)
    try { $doc = $Text | ConvertFrom-Json }
    catch { return $null }
    if ($null -eq $doc) { return $null }
    $cat = @{ Source = $Source; RootState = [string](Get-JsonValue $doc 'root_state'); Root = [string](Get-JsonValue $doc 'root'); Platforms = @{} }
    foreach ($p in @(Get-JsonValue $doc 'platforms')) {
        if ($null -eq $p) { continue }
        $name = [string](Get-JsonValue $p 'platform')
        $versions = @()
        foreach ($v in @(Get-JsonValue $p 'versions')) {
            if ($null -ne $v) { $versions += [string](Get-JsonValue $v 'version') }
        }
        $skipped = @{}
        foreach ($s in @(Get-JsonValue $p 'skipped')) {
            if ($null -ne $s) { $skipped[[string](Get-JsonValue $s 'dir')] = [string](Get-JsonValue $s 'reason') }
        }
        $latest = Get-JsonValue $p 'latest'
        $latestText = ''
        if ($null -ne $latest) { $latestText = [string]$latest }
        $cat.Platforms[$name] = @{ Latest = $latestText; Versions = $versions; Skipped = $skipped; Error = [string](Get-JsonValue $p 'error') }
    }
    return $cat
}

# HTTP request to the local administration interface without a proxy; returns Code (0 when nothing
# answered), Body and Problem
function Invoke-LocalHttp {
    param([string]$Method, [string]$Url)
    $req = [System.Net.HttpWebRequest]::Create($Url)
    $req.Method = $Method
    $req.Proxy = $null
    $req.Timeout = 15000
    $req.ReadWriteTimeout = 30000
    if ($Method -eq 'POST') { $req.ContentLength = 0 }
    $resp = $null
    try { $resp = $req.GetResponse() }
    catch {
        $ex = $_.Exception
        while ($null -ne $ex -and -not ($ex -is [System.Net.WebException])) { $ex = $ex.InnerException }
        if ($null -ne $ex -and $null -ne $ex.Response) { $resp = $ex.Response }
        elseif ($null -ne $ex) { return @{ Code = 0; Body = ''; Problem = $ex.Message } }
        else { return @{ Code = 0; Body = ''; Problem = $_.Exception.Message } }
    }
    try {
        $reader = New-Object System.IO.StreamReader -ArgumentList $resp.GetResponseStream(), $Utf8NoBom
        $body = $reader.ReadToEnd()
        return @{ Code = [int]$resp.StatusCode; Body = $body; Problem = '' }
    }
    finally { $resp.Close() }
}

# GET or POST (rescan) on the target's administration interface; returns Code (0 when nothing answered,
# -1 under -DryRun), Body and Problem
function Invoke-Admin {
    param([hashtable]$T, [switch]$Rescan, [switch]$Always)
    $path = '/admin/client-update'
    $method = 'GET'
    if ($Rescan) { $path = '/admin/client-update/rescan'; $method = 'POST' }
    $url = $T.Admin + $path
    if ($T.Transport -eq 'local') {
        if ($DryRun -and -not $Always) {
            Show-DryRun 'Invoke-WebRequest' @('-Method', $method, '-Uri', $url)
            return @{ Code = -1; Body = ''; Problem = 'dry run' }
        }
        return Invoke-LocalHttp -Method $method -Url $url
    }
    $curl = "curl -s -S --max-time 30 -w '\n%{http_code}'"
    if ($Rescan) { $curl += ' -X POST' }
    $r = Invoke-Remote -SshHost $T.SshHost -Command ('{0} {1}' -f $curl, $url)
    if ($r.DryRun) { return @{ Code = -1; Body = ''; Problem = 'dry run' } }
    $lines = @($r.Lines)
    if ($lines.Count -eq 0) { return @{ Code = 0; Body = ''; Problem = ('ssh {0} failed (exit {1})' -f $T.SshHost, $r.Code) } }
    $codeText = $lines[$lines.Count - 1].Trim()
    $body = ''
    if ($lines.Count -gt 1) { $body = ($lines[0..($lines.Count - 2)] -join "`n") }
    $code = 0
    if ($codeText -match '^[0-9]{3}\z') { $code = [int]$codeText }
    $problem = ''
    if ($code -eq 0) { $problem = ('curl on {0} got no answer from {1} (exit {2})' -f $T.SshHost, $url, $r.Code) }
    return @{ Code = $code; Body = $body; Problem = $problem }
}

# Newest strict version directory of a local platform directory without a YANKED file; '' when none
function Get-DirectoryLatest {
    param([string]$PlatformDir)
    $best = ''
    if (-not (Test-Path -LiteralPath $PlatformDir -PathType Container)) { return $best }
    foreach ($d in @(Get-ChildItem -LiteralPath $PlatformDir -Directory -Force)) {
        if (-not (Test-StrictVersion $d.Name)) { continue }
        if (Test-Path -LiteralPath (Join-Path $d.FullName 'YANKED')) { continue }
        if ($best -eq '' -or (Compare-StrictVersion $d.Name $best) -gt 0) { $best = $d.Name }
    }
    return $best
}

function Get-WorkspaceVersion {
    $text = [System.IO.File]::ReadAllText((Join-Path $RepoRoot 'Cargo.toml'), $Utf8NoBom)
    $m = [regex]::Match($text, '(?ms)^\[workspace\.package\][^\[]*?^version\s*=\s*"([^"]+)"')
    if (-not $m.Success) { return '' }
    return $m.Groups[1].Value
}

# The commit the local tag v<version> names; '' when the tag does not exist
function Get-LocalTagCommit {
    $tag = Invoke-Git -GitArgs @('rev-parse', '--verify', '-q', ('refs/tags/v{0}^{{commit}}' -f $Version)) -Always
    if ($tag.Code -ne 0 -or $tag.Lines.Count -eq 0) { return '' }
    return $tag.Lines[0].Trim()
}

# Version directories of the build: windows, and macos unless -SkipMac
function Get-BuildDirs {
    $dirs = [ordered]@{ 'windows' = (Join-Path (Join-Path $script:LayoutFull 'windows') $Version) }
    if (-not $SkipMac) { $dirs['macos'] = Join-Path (Join-Path $script:LayoutFull 'macos') $Version }
    return $dirs
}

# The release notes of the version, '' when the repository has none
function Get-NotesFile {
    $notes = Join-Path $NotesDir ($Version + '.json')
    if (Test-Path -LiteralPath $notes -PathType Leaf) { return $notes }
    return ''
}

# Why a version directory cannot go out as an update: connection.env missing or not in its manifest, or a
# .pem or .env file in it; '' when it can
function Get-LayoutContentProblem {
    param([string]$Dir)
    $conn = Join-Path $Dir 'connection.env'
    if (-not (Test-Path -LiteralPath $conn -PathType Leaf)) {
        return ('{0} has no connection.env: an updated App would lose its connection settings' -f $Dir)
    }
    $listed = @(@(Get-JsonValue (Read-Manifest $Dir) 'files') | Where-Object { $null -ne $_ -and [string](Get-JsonValue $_ 'path') -ceq 'connection.env' })
    if ($listed.Count -ne 1) { return ('the manifest of {0} does not list connection.env' -f $Dir) }
    $bad = @(Get-ChildItem -LiteralPath $Dir -Recurse -File -Force | Where-Object { $_.Name -like '*.pem' -or $_.Name -eq '.env' } |
            ForEach-Object { $_.FullName.Substring($Dir.Length + 1) })
    if ($bad.Count -gt 0) { return ('{0} holds {1}: updates never carry a CA certificate or personal settings' -f $Dir, ($bad -join ', ')) }
    return ''
}

# The release connection profile and the CA certificate of the packages: checked before anything is built or sent
function Test-ReleaseInputs {
    $profilePath = Get-AppConnectionProfilePath -RepoRoot $RepoRoot -ProfileName 'release'
    $conn = Test-AppConnectionFile -Path $profilePath -RequireCertsCa
    if (-not $conn.Ok) { Stop-Publish ('the release connection profile {0}: {1}' -f $profilePath, $conn.Problem) }
    else {
        foreach ($w in $conn.Warnings) { Write-KLog 'WARN' $script:Ns ('msg="{0}" file="{1}"' -f $w, $profilePath) }
        $guard = Test-AppConnectionTrackedPublicAddress -Path $profilePath -HostName $conn.HostName
        if ($guard.Problem) { Stop-Publish ('the release connection profile {0}: {1}' -f $profilePath, $guard.Problem) }
        elseif ($guard.Warning) { Write-KLog 'WARN' $script:Ns ('msg="{0}"' -f $guard.Warning) }
        Write-KLog 'INFO' $script:Ns ('profile=release file="configs\app-connection\release.env" sha256={0} addr={1}' -f $conn.Sha256, $conn.Addr)
    }
    $ca = Test-AppConnectionCa -Path $script:CaFull -ProfileName 'release' -AllowExpiringCa:$AllowExpiringCa
    foreach ($w in $ca.Warnings) { Write-KLog 'WARN' $script:Ns ('msg="{0}"' -f $w) }
    if (-not $ca.Ok) {
        $hint = ''
        if (-not (Test-Path -LiteralPath $script:CaFull)) { $hint = '; pass -Ca <ca.pem> (the CA certificate the gateway uses now)' }
        Stop-Publish ('CA certificate {0} ({1}): {2}{3}' -f $script:CaFull, $script:CaOrigin, $ca.Problem, $hint)
        return $null
    }
    Write-KLog 'INFO' $script:Ns ('{0} source={1}' -f $ca.Summary, $script:CaOrigin)
    return $ca
}

# ---------------------------------------------------------------- build steps
function Invoke-StepChecks {
    $tag = 'v' + $Version
    $ws = Get-WorkspaceVersion
    if ($ws -cne $Version) {
        Stop-Publish ('-Version {0} differs from [workspace.package] version {1} of Cargo.toml; set the version, commit and tag first' -f $Version, $ws)
    }
    $code = 0
    try { & (Join-Path $PSScriptRoot 'check-versions.ps1'); $code = $LASTEXITCODE }
    catch { $code = 1; Write-KLog 'ERROR' 'publish.checks' ('msg="{0}"' -f $_.Exception.Message) }
    if ($code -ne 0) { Stop-Publish 'check-versions.ps1 failed: the version numbers of the repository differ' }

    $status = Invoke-Git -GitArgs @('status', '--porcelain') -Always
    if ($status.Code -ne 0) { Stop-Publish 'git status failed' }
    elseif ($status.Lines.Count -gt 0) {
        Stop-Publish ('the working tree is not clean ({0} entries in git status --porcelain); commit first, a release is built from its tag only' -f $status.Lines.Count)
    }
    $head = Invoke-Git -GitArgs @('rev-parse', '--verify', '-q', 'HEAD') -Always
    $headHash = ''
    if ($head.Code -eq 0 -and $head.Lines.Count -gt 0) { $headHash = $head.Lines[0].Trim() }
    $tagCommit = Get-LocalTagCommit
    if (-not $tagCommit) {
        Stop-Publish ('tag {0} does not exist; create it on the release commit: git tag {0}; git push origin {0}' -f $tag)
    }
    elseif ($tagCommit -cne $headHash) {
        Stop-Publish ('tag {0} points to {1}, not to HEAD {2}; check out the tag or move HEAD to it' -f $tag, $tagCommit.Substring(0, 7), $headHash.Substring(0, [Math]::Min(7, $headHash.Length)))
    }

    $remote = Invoke-Git -GitArgs @('ls-remote', '--tags', 'origin')
    if (-not $remote.DryRun) {
        if ($remote.Code -ne 0) { Stop-Publish 'git ls-remote origin failed; the tag must be on origin, where the Mac fetches it' }
        else {
            $plain = ''
            $peeled = ''
            foreach ($line in $remote.Lines) {
                $parts = $line -split '\s+'
                if ($parts.Count -lt 2) { continue }
                if ($parts[1] -ceq ('refs/tags/' + $tag)) { $plain = $parts[0] }
                if ($parts[1] -ceq ('refs/tags/' + $tag + '^{}')) { $peeled = $parts[0] }
            }
            $remoteCommit = $peeled
            if (-not $remoteCommit) { $remoteCommit = $plain }
            if (-not $remoteCommit) { Stop-Publish ('origin has no tag {0}; push it: git push origin {0}' -f $tag) }
            elseif ($tagCommit -and $remoteCommit -cne $tagCommit) {
                Stop-Publish ('tag {0} on origin is commit {1}, here {2}; the tag must not move once pushed' -f $tag, $remoteCommit.Substring(0, 7), $tagCommit.Substring(0, 7))
            }
            else { Write-KLog 'INFO' 'publish.checks' ('origin_tag={0} commit={1}' -f $tag, $remoteCommit.Substring(0, 7)) }
        }
    }

    $mainPub = Join-Path $KeysDir 'update.pub'
    if (-not (Test-Path -LiteralPath $mainPub -PathType Leaf)) {
        Stop-Publish ('{0} is missing: the App would carry no update key; generate the keys and commit the .pub files first' -f $mainPub)
    }
    if (-not (Test-Path -LiteralPath (Join-Path $KeysDir 'update-backup.pub') -PathType Leaf)) {
        Write-KLog 'WARN' 'publish.checks' 'msg="update-backup.pub is missing: the App trusts no backup key, so losing update.key would need a reinstall by hand"'
    }
    $notes = Get-NotesFile
    if ($notes) { Write-KLog 'INFO' 'publish.checks' ('notes="{0}"' -f $notes) }
    else { Write-KLog 'WARN' 'publish.checks' ('msg="no release notes: apps\kunlun-trading-app\package\release-notes\{0}.json does not exist; the update is offered without notes"' -f $Version) }
    if (-not (Get-Command git -ErrorAction SilentlyContinue)) { Stop-Publish 'git not found' }
    if (-not $SkipMac -and -not (Get-Command ssh -ErrorAction SilentlyContinue)) { Stop-Publish 'ssh not found (Windows: the OpenSSH client feature)' }
    $null = Test-ReleaseInputs
    Write-KLog 'INFO' 'publish.checks' ('version={0} tag={1} head={2}' -f $Version, $tag, $headHash.Substring(0, [Math]::Min(7, $headHash.Length)))
}

function Invoke-StepWindows {
    $appExe = Join-Path (Get-CargoTargetDir) 'release\kunlun-trading-app.exe'
    $running = @(Get-Process -Name 'kunlun-trading-app' -ErrorAction SilentlyContinue | Where-Object {
            $p = $null
            try { $p = $_.Path } catch { $p = $null }
            $p -and ($p -ieq $appExe)
        })
    if ($running.Count -gt 0) {
        Stop-Publish ('kunlun-trading-app runs from {0} (pid {1}) and locks the file the build replaces; close it, or build in another directory with $env:CARGO_TARGET_DIR' -f $appExe, (($running | ForEach-Object { $_.Id }) -join ','))
    }
    $psExe = (Get-Process -Id $PID).Path
    $packArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $PSScriptRoot 'pack-client.ps1'),
        '-Profile', 'release', '-Ca', $script:CaFull, '-UpdateLayout', $script:LayoutFull, '-OutDir', $script:DistFull)
    if ($AllowExpiringCa) { $packArgs += '-AllowExpiringCa' }
    $notes = Get-NotesFile
    if ($notes) { $packArgs += @('-NotesFile', $notes) }
    $code = Invoke-Native -Exe $psExe -Arguments $packArgs
    if ($code -ne 0) { Stop-Publish ('pack-client.ps1 failed (exit {0}); its log above says why' -f $code); return }
    if ($DryRun) { return }
    $dir = (Get-BuildDirs)['windows']
    $problem = Get-ManifestProblem -Dir $dir -PlatformName 'windows'
    if ($problem) { Stop-Publish $problem; return }
    Write-KLog 'INFO' 'publish.windows' ('signed=no dir="{0}"' -f $dir)
}

function Invoke-StepMac {
    $caCheck = Test-AppConnectionCa -Path $script:CaFull -ProfileName 'release' -AllowExpiringCa:$AllowExpiringCa
    if (-not $caCheck.Ok) { Stop-Publish ('CA certificate {0}: {1}; pass -Ca <ca.pem>' -f $script:CaFull, $caCheck.Problem); return }
    $tag = 'v' + $Version
    $vq = "'" + $tag + "'"
    $cargoEnv = 'test -f ~/.cargo/env && . ~/.cargo/env;'
    $remoteVersionDir = '{0}/macos/{1}' -f $MacLayout, $Version
    $tagCommit = Get-LocalTagCommit
    if (-not $tagCommit) { Stop-Publish ('tag {0} does not exist here, so the Mac build cannot be compared with it' -f $tag) }

    $status = Invoke-Remote -SshHost $MacHost -Command ('cd {0} && git status --porcelain' -f $MacRepo)
    if ($status.Code -ne 0) { Stop-Publish ('git status in ~/{0} on {1} failed (exit {2}); is the Mac reachable?' -f $MacRepo, $MacHost, $status.Code); return }
    if ($status.Lines.Count -gt 0) {
        Stop-Publish ('~/{0} on {1} is not clean ({2} entries in git status --porcelain); it is a build-only clone, clean it by hand' -f $MacRepo, $MacHost, $status.Lines.Count)
        return
    }
    $orig = Invoke-Remote -SshHost $MacHost -Command ('cd {0} && (git symbolic-ref -q --short HEAD || git rev-parse HEAD)' -f $MacRepo)
    $origRef = '<the branch it was on>'
    if (-not $DryRun) {
        if ($orig.Code -ne 0 -or $orig.Lines.Count -eq 0) { Stop-Publish ('cannot read the current branch of ~/{0} on the Mac' -f $MacRepo); return }
        $origRef = $orig.Lines[0].Trim()
        if ($origRef -cnotmatch '^[A-Za-z0-9._/-]+\z') { Stop-Publish ('unexpected branch name on the Mac: {0}' -f $origRef); return }
    }
    $code = (Invoke-Remote -SshHost $MacHost -Command ('cd {0} && git fetch --tags' -f $MacRepo) -Stream).Code
    if ($code -ne 0) { Stop-Publish ('git fetch --tags on the Mac failed (exit {0})' -f $code); return }
    $macTag = Invoke-Remote -SshHost $MacHost -Command ('cd {0} && git rev-parse --verify -q {1}' -f $MacRepo, ("'refs/tags/" + $tag + "^{commit}'"))
    if (-not $DryRun) {
        $macCommit = ''
        if ($macTag.Code -eq 0 -and $macTag.Lines.Count -gt 0) { $macCommit = $macTag.Lines[0].Trim() }
        if (-not $macCommit) { Stop-Publish ('the Mac has no tag {0} after git fetch --tags; push it: git push origin {0}' -f $tag); return }
        if ($tagCommit -and $macCommit -cne $tagCommit) {
            Stop-Publish ('tag {0} on the Mac is commit {1}, here {2}; on the Mac run git tag -d {0} and git fetch --tags' -f $tag, $macCommit.Substring(0, 7), $tagCommit.Substring(0, 7))
            return
        }
    }

    $checkedOut = $false
    try {
        $code = (Invoke-Remote -SshHost $MacHost -Command ('cd {0} && git checkout -q --detach {1}' -f $MacRepo, $vq) -Stream).Code
        if ($code -ne 0) { Stop-Publish ('git checkout {0} on the Mac failed (exit {1})' -f $tag, $code); return }
        $checkedOut = $true

        $targets = Invoke-Remote -SshHost $MacHost -Command ('{0} rustup target list --installed' -f $cargoEnv)
        if (-not $DryRun) {
            if ($targets.Code -ne 0) { Stop-Publish 'rustup target list --installed failed on the Mac'; return }
            $installed = @($targets.Lines | ForEach-Object { $_.Trim() })
            foreach ($t in $MacTriples) {
                if ($installed -cnotcontains $t) { Stop-Publish ('Rust target {0} is not installed on the Mac; run there once: rustup target add {0}' -f $t); return }
            }
        }

        # The CA certificate of the macOS package: the public ca.pem only, never a key
        $code = (Invoke-Remote -SshHost $MacHost -Command ('mkdir -p {0}' -f ($MacCaPath.Substring(0, $MacCaPath.LastIndexOf('/'))))).Code
        if ($code -ne 0) { Stop-Publish ('cannot create the folder of ~/{0} on the Mac (exit {1})' -f $MacCaPath, $code); return }
        $code = Invoke-Native -Exe 'scp' -Arguments ($SshOptions + @('-q', (Split-Path -Leaf $script:CaFull), ('{0}:{1}' -f $MacHost, $MacCaPath))) -WorkDir (Split-Path -Parent $script:CaFull)
        if ($code -ne 0) { Stop-Publish ('scp of the CA certificate to ~/{0} on the Mac failed (exit {1})' -f $MacCaPath, $code); return }
        if (-not $DryRun) { Write-KLog 'INFO' 'publish.mac' ('ca="{0}" sent_to="~/{1}" sha256={2}' -f $script:CaFull, $MacCaPath, ($caCheck.Fingerprints -join ',')) }

        # The release connection profile: the same file the Windows package was made from
        $profileFull = Get-AppConnectionProfilePath -RepoRoot $RepoRoot -ProfileName 'release'
        $code = Invoke-Native -Exe 'scp' -Arguments ($SshOptions + @('-q', (Split-Path -Leaf $profileFull), ('{0}:{1}' -f $MacHost, $MacProfilePath))) -WorkDir (Split-Path -Parent $profileFull)
        if ($code -ne 0) { Stop-Publish ('scp of the release connection profile to ~/{0} on the Mac failed (exit {1})' -f $MacProfilePath, $code); return }
        if (-not $DryRun) { Write-KLog 'INFO' 'publish.mac' ('profile="{0}" sent_to="~/{1}"' -f $profileFull, $MacProfilePath) }

        $pack = '{0} cd {1} && bash scripts/dev/pack-client.sh --profile release --ca ~/{2} --universal --update-layout ~/{3}' -f $cargoEnv, $MacRepo, $MacCaPath, $MacLayout
        if (Get-NotesFile) { $pack += (' --notes-file apps/kunlun-trading-app/package/release-notes/{0}.json' -f $Version) }
        if ($MacSkipTests) { $pack += ' --skip-tests' }
        if ($AllowExpiringCa) { $pack += ' --allow-expiring-ca' }
        $code = (Invoke-Remote -SshHost $MacHost -Command $pack -Stream).Code
        if ($code -ne 0) { Stop-Publish ('pack-client.sh --universal failed on the Mac (exit {0}); its log above says why' -f $code); return }

        $lipo = Invoke-Remote -SshHost $MacHost -Command ('cd {0} && lipo -info kunlun-trading-app' -f $remoteVersionDir)
        if (-not $DryRun) {
            $text = ($lipo.Lines -join ' ')
            Write-KLog 'INFO' 'publish.mac' ('lipo="{0}"' -f $text.Trim())
            if ($lipo.Code -ne 0 -or $text -notmatch '\barm64\b' -or $text -notmatch '\bx86_64\b') {
                Stop-Publish 'lipo -info does not name both arm64 and x86_64: the App is not a universal binary'
                return
            }
        }
        $expected = 'kunlun-trading-app ' + $Version
        foreach ($run in @(@('arm64', './kunlun-trading-app --version'), @('x86_64', 'arch -x86_64 ./kunlun-trading-app --version'))) {
            $probe = Invoke-Remote -SshHost $MacHost -Command ('cd {0} && {1}' -f $remoteVersionDir, $run[1])
            if ($DryRun) { continue }
            $first = ''
            if ($probe.Lines.Count -gt 0) { $first = $probe.Lines[0].Trim() }
            if ($probe.Code -ne 0 -or $first -cne $expected) {
                Stop-Publish ('the {0} part of the App does not start or prints another version: {1} (exit {2})' -f $run[0], $first, $probe.Code)
                return
            }
            Write-KLog 'INFO' 'publish.mac' ('smoke={0} version="{1}"' -f $run[0], $first)
        }
        $disk = Invoke-Remote -SshHost $MacHost -Command ('du -sh {0}/target; df -h ~ | tail -1' -f $MacRepo)
        foreach ($line in $disk.Lines) { Write-KLog 'INFO' 'publish.mac' ('disk="{0}"' -f $line.Trim()) }
    }
    finally {
        if ($checkedOut -or $DryRun) {
            $back = Invoke-Remote -SshHost $MacHost -Command ('cd {0} && git checkout -q {1}' -f $MacRepo, ("'" + $origRef + "'"))
            if ($back.Code -ne 0) {
                Write-KLog 'WARN' 'publish.mac' ('msg="could not check out {0} again in ~/{1} on the Mac; do it by hand"' -f $origRef, $MacRepo)
            }
        }
    }
    # Back to this machine: the version directory through a temporary name, and the package archive
    $macDir = Join-Path $script:LayoutFull 'macos'
    $incomingName = '.incoming-' + $Version
    $incoming = Join-Path $macDir $incomingName
    $local = Join-Path $macDir $Version
    if (-not $DryRun) {
        New-Item -ItemType Directory -Force -Path $macDir | Out-Null
        if (Test-Path -LiteralPath $incoming) { Remove-Item -LiteralPath $incoming -Recurse -Force }
    }
    $code = Invoke-Native -Exe 'scp' -Arguments ($SshOptions + @('-r', '-q', ('{0}:{1}' -f $MacHost, $remoteVersionDir), $incomingName)) -WorkDir $macDir
    if ($code -ne 0) { Stop-Publish ('scp of the macOS version directory failed (exit {0})' -f $code); return }
    if (-not $DryRun) {
        if (Test-Path -LiteralPath $local) { Remove-Item -LiteralPath $local -Recurse -Force }
        Move-Item -LiteralPath $incoming -Destination $local
        $problem = Get-ManifestProblem -Dir $local -PlatformName 'macos'
        if ($problem) { Stop-Publish $problem; return }
        New-Item -ItemType Directory -Force -Path $script:DistFull | Out-Null
    }
    $pkgName = 'kunlun-trading-app-{0}-{1}' -f $Version, $MacPackageTarget
    $archive = $pkgName + '.tar.gz'
    $code = Invoke-Native -Exe 'scp' -Arguments ($SshOptions + @('-q', ('{0}:{1}/dist/{2}' -f $MacHost, $MacRepo, $archive), $archive)) -WorkDir $script:DistFull
    if ($code -ne 0) { Stop-Publish ('scp of {0} failed (exit {1})' -f $archive, $code); return }
    if ($DryRun) {
        Write-Host ('  dry-run> (checks {0}: no .pem or .env file, connection.env equal to the Windows one; {1}: certs/ca.pem with the fingerprints of the CA sent)' -f $local, $archive) -ForegroundColor Cyan
        return
    }
    Write-KLog 'INFO' 'publish.mac' ('signed=no dir="{0}" archive="{1}"' -f $local, (Join-Path $script:DistFull $archive))

    # The version directory carries no CA; the package to hand out carries the CA that was sent
    $problem = Get-LayoutContentProblem $local
    if ($problem) { Stop-Publish $problem; return }
    $tarExe = Join-Path $env:SystemRoot 'System32\tar.exe'
    if (-not (Test-Path -LiteralPath $tarExe -PathType Leaf)) { $tarExe = 'tar' }
    $unpack = Join-Path ([System.IO.Path]::GetTempPath()) ('kunlun-publish-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force -Path $unpack | Out-Null
    try {
        $code = Invoke-Native -Exe $tarExe -Arguments @('-xzf', (Join-Path $script:DistFull $archive), '-C', $unpack, ($pkgName + '/certs/ca.pem')) -Always
        $packed = Join-Path $unpack ($pkgName + '\certs\ca.pem')
        if ($code -ne 0 -or -not (Test-Path -LiteralPath $packed -PathType Leaf)) { Stop-Publish ('{0} holds no certs/ca.pem (tar exit {1})' -f $archive, $code); return }
        $packedCheck = Test-AppConnectionCa -Path $packed -ProfileName 'dev'
        $want = $caCheck.Fingerprints -join ','
        $got = $packedCheck.Fingerprints -join ','
        if (-not $packedCheck.Ok -or $got -cne $want) {
            Stop-Publish ('certs/ca.pem of {0} is not the CA certificate sent ({1}): sha256 {2}, expected {3}' -f $archive, $packedCheck.Problem, $got, $want)
            return
        }
        Write-KLog 'INFO' 'publish.mac' ('archive_ca=certs/ca.pem sha256={0} match=yes' -f $got)
    }
    finally {
        Remove-Item -LiteralPath $unpack -Recurse -Force -ErrorAction SilentlyContinue
    }
    $winConn = Join-Path (Join-Path (Join-Path $script:LayoutFull 'windows') $Version) 'connection.env'
    if (Test-Path -LiteralPath $winConn -PathType Leaf) {
        $a = (Get-FileHash -LiteralPath $winConn -Algorithm SHA256).Hash
        $b = (Get-FileHash -LiteralPath (Join-Path $local 'connection.env') -Algorithm SHA256).Hash
        if ($a -cne $b) { Stop-Publish ('the connection.env of the Windows and macOS version directories differ; build both from the same tag'); return }
        Write-KLog 'INFO' 'publish.mac' ('connection.env=same_as_windows sha256={0}' -f $b.ToLowerInvariant())
    }
    else {
        Write-KLog 'WARN' 'publish.mac' 'msg="no Windows version directory yet to compare connection.env with; the verify step compares them"'
    }
}

function Invoke-StepSign {
    $dirs = Get-BuildDirs
    if (-not $DryRun) {
        foreach ($p in $dirs.Keys) {
            if (-not (Test-Path -LiteralPath $dirs[$p] -PathType Container)) {
                Stop-Publish ('{0} does not exist; run the {1} step first' -f $dirs[$p], $(if ($p -eq 'windows') { 'windows' } else { 'mac' }))
                return
            }
        }
        if (-not (Test-Path -LiteralPath $script:KeyFull -PathType Leaf)) {
            Stop-Publish ('signing key not found: {0} (pass -KeyFile)' -f $script:KeyFull)
            return
        }
    }
    $secret = Get-KunlunSecret
    $signArgs = @('sign-update', '--key', $script:KeyFull)
    $stdin = $null
    if ($PasswordStdin) {
        $signArgs += '--password-stdin'
        if (-not $DryRun) { $stdin = [Console]::In.ReadLine() }
        if (-not $DryRun -and $null -eq $stdin) { Stop-Publish 'no password line on standard input'; return }
    }
    $signArgs += @($dirs.Values)
    $code = Invoke-Native -Exe $secret -Arguments $signArgs -Stdin $stdin
    if ($code -ne 0) { Stop-Publish ('sign-update failed (exit {0}): a wrong password, or a directory that does not check out; see above' -f $code) }
}

function Invoke-StepVerify {
    $dirs = Get-BuildDirs
    if ($DryRun) {
        [void](Test-Signed -Dirs @($dirs.Values))
        return
    }
    $connHashes = @{}
    foreach ($p in $dirs.Keys) {
        if (-not (Test-Path -LiteralPath $dirs[$p] -PathType Container)) { Stop-Publish ('{0} does not exist' -f $dirs[$p]); return }
        $problem = Get-ManifestProblem -Dir $dirs[$p] -PlatformName $p
        if ($problem) { Stop-Publish $problem; return }
        $problem = Get-LayoutContentProblem $dirs[$p]
        if ($problem) { Stop-Publish $problem; return }
        $connHashes[$p] = (Get-FileHash -LiteralPath (Join-Path $dirs[$p] 'connection.env') -Algorithm SHA256).Hash.ToLowerInvariant()
    }
    if (@($connHashes.Values | Sort-Object -Unique).Count -gt 1) {
        Stop-Publish ('the version directories carry different connection.env files ({0}); build them again from the tag' -f (($dirs.Keys | ForEach-Object { '{0}={1}' -f $_, $connHashes[$_] }) -join ' '))
        return
    }
    if (-not (Test-Signed -Dirs @($dirs.Values))) { return }
    $commits = @{}
    foreach ($p in $dirs.Keys) { $commits[$p] = [string](Get-JsonValue (Read-Manifest $dirs[$p]) 'commit') }
    $distinct = @($commits.Values | Sort-Object -Unique)
    if ($distinct.Count -gt 1) {
        Stop-Publish ('the version directories were built from different commits ({0}); build them again from the tag' -f (($dirs.Keys | ForEach-Object { '{0}={1}' -f $_, $commits[$_] }) -join ' '))
        return
    }
    if ($distinct[0].EndsWith('-dirty')) {
        Write-KLog 'WARN' 'publish.verify' ('msg="a trial build (commit {0}): -Upload refuses it except for the local target"' -f $distinct[0])
    }
    # The zip pack-client wrote together with the Windows version directory holds the same manifest
    $layoutHash = (Get-FileHash -LiteralPath (Join-Path $dirs['windows'] $ManifestName) -Algorithm SHA256).Hash
    $match = ''
    foreach ($pkg in @(Get-ChildItem -LiteralPath $script:DistFull -Directory -Filter ('kunlun-trading-app-{0}-*-windows-*' -f $Version) -ErrorAction SilentlyContinue)) {
        $m = Join-Path $pkg.FullName $ManifestName
        $zip = $pkg.FullName + '.zip'
        if ((Test-Path -LiteralPath $m -PathType Leaf) -and (Test-Path -LiteralPath $zip -PathType Leaf)) {
            if ((Get-FileHash -LiteralPath $m -Algorithm SHA256).Hash -ceq $layoutHash) { $match = $zip }
        }
    }
    if ($match) {
        $handoutCa = Test-AppConnectionCa -Path (Join-Path ($match.Substring(0, $match.Length - 4)) 'certs\ca.pem') -ProfileName 'dev'
        $caText = 'none'
        if ($handoutCa.Ok) { $caText = $handoutCa.Fingerprints -join ',' }
        Write-KLog 'INFO' 'publish.verify' ('handout="{0}" ca.sha256={1} connection.env.sha256={2}' -f $match, $caText, $connHashes['windows'])
        if (-not $handoutCa.Ok) { Write-KLog 'WARN' 'publish.verify' ('msg="the package to hand out has no usable certs\ca.pem: {0}; run -Step windows again"' -f $handoutCa.Problem) }
    }
    else { Write-KLog 'WARN' 'publish.verify' ('msg="no zip in {0} holds this Windows version directory; run -Step windows again for a package to hand out"' -f $script:DistFull) }
    Write-KLog 'INFO' 'publish.verify' ('msg="ready to upload" version={0} commit={1} dirs="{2}"' -f $Version, $distinct[0], (@($dirs.Values) -join ';'))
    $releaseTarget = '<target>'
    $sshTargets = @($UploadTargets.Keys | Where-Object { $_ -cne 'local' })
    if ($sshTargets.Count -gt 0) { $releaseTarget = $sshTargets[0] }
    Write-KLog 'INFO' 'publish.next' ('try="{0}" release="{1}"' -f
        ('.\scripts\dev\publish-update.ps1 -Version {0} -Upload -Target local' -f $Version),
        ('.\scripts\dev\publish-update.ps1 -Version {0} -Upload -Target {1}' -f $Version, $releaseTarget))
}

# ---------------------------------------------------------------- upload
function Invoke-Upload {
    $t = $UploadTargets[$script:TargetName]
    $ns = 'publish.upload'
    $script:Ns = $ns
    $root = $t.Root
    $remoteRoot = ''
    if ($t.Transport -eq 'local') { $root = $script:LocalRootFull }
    else { $remoteRoot = ConvertTo-RemotePath $root }

    # 1. the signed version directories on this machine
    $dirs = [ordered]@{}
    foreach ($p in $script:Platforms) { $dirs[$p] = Join-Path (Join-Path $script:LayoutFull $p) $Version }
    $present = @()
    foreach ($p in $dirs.Keys) {
        $dir = $dirs[$p]
        if (-not (Test-Path -LiteralPath $dir -PathType Container)) { Stop-Publish ('{0} does not exist; run -Build first (or leave {1} out with -Platform)' -f $dir, $p); continue }
        $problem = Get-ManifestProblem -Dir $dir -PlatformName $p
        if ($problem) { Stop-Publish $problem; continue }
        if (-not (Test-Path -LiteralPath (Join-Path $dir $SignatureName) -PathType Leaf)) { Stop-Publish ('{0} is not signed; run -Build -Step sign,verify' -f $dir); continue }
        $problem = Get-LayoutContentProblem $dir
        if ($problem) { Stop-Publish $problem; continue }
        $commit = [string](Get-JsonValue (Read-Manifest $dir) 'commit')
        if ($commit.EndsWith('-dirty')) {
            if ($t.AllowDirty) {
                Write-KLog 'WARN' $ns ('msg="trial build (commit {0}), accepted only by this target" platform={1}' -f $commit, $p)
            }
            else {
                Stop-Publish ('{0} is a trial build (commit {1}): only a build of a clean tagged commit goes to {2}' -f $dir, $commit, $script:TargetName)
                continue
            }
        }
        $present += $dir
    }
    if ($present.Count -gt 0) {
        if (Test-Signed -Dirs $present -ForCheck) { Write-KLog 'INFO' $ns ('verified={0}' -f $present.Count) }
    }

    # 2. what the target offers now
    $catalog = $null
    if ($AdminJson) {
        $catalog = ConvertFrom-Catalog -Text ([System.IO.File]::ReadAllText($script:AdminJsonFull, $Utf8NoBom)) -Source ('file ' + $script:AdminJsonFull)
        if ($null -eq $catalog) { Stop-Publish ('{0} is not an answer of GET /admin/client-update' -f $script:AdminJsonFull) }
    }
    else {
        $answer = Invoke-Admin -T $t -Always:($t.Transport -eq 'local')
        if ($answer.Code -eq 200) {
            $catalog = ConvertFrom-Catalog -Text $answer.Body -Source ('{0} on {1}' -f $t.Admin, $script:TargetName)
            if ($null -eq $catalog) { Stop-Publish ('the answer of {0}/admin/client-update on {1} is not JSON' -f $t.Admin, $script:TargetName) }
        }
        elseif ($answer.Code -eq -1) { }
        elseif ($t.Transport -eq 'local') {
            Write-KLog 'WARN' $ns ('msg="kunlun-system does not answer here ({0}); the latest versions are read from the root directory, and the rescan is left to the next start of the cluster" root="{1}"' -f ($(if ($answer.Code -eq 404) { 'client updates are off' } else { $answer.Problem })), $root)
            $catalog = @{ Source = 'directory ' + $root; RootState = 'unknown'; Root = $root; Platforms = @{} }
            foreach ($p in $AllPlatforms) {
                $catalog.Platforms[$p] = @{ Latest = (Get-DirectoryLatest (Join-Path $root $p)); Versions = @(); Skipped = @{}; Error = '' }
            }
        }
        elseif ($answer.Code -eq 404) {
            Stop-Publish ('kunlun-system on {0} has client updates off ([client_update] enabled = false); switch them on first' -f $script:TargetName)
        }
        else {
            Stop-Publish ('kunlun-system on {0} does not answer: {1}' -f $script:TargetName, $(if ($answer.Problem) { $answer.Problem } else { 'HTTP ' + $answer.Code }))
        }
    }
    if ($null -ne $catalog) {
        if ($catalog.RootState -like 'error*') { Stop-Publish ('kunlun-system on {0} cannot read its update root: {1}' -f $script:TargetName, $catalog.RootState) }
        elseif ($catalog.RootState -eq 'missing') { Write-KLog 'INFO' $ns ('msg="the update root does not exist yet; the upload creates it" root="{0}"' -f $root) }
    }
    foreach ($p in $script:Platforms) {
        $latest = '?'
        if ($null -ne $catalog) {
            if (-not $catalog.Platforms.ContainsKey($p)) {
                Stop-Publish ('{0} does not serve the platform {1} ([client_update] platforms)' -f $script:TargetName, $p)
                continue
            }
            $latest = $catalog.Platforms[$p].Latest
            if (-not $latest) { $latest = 'none' }
            elseif ((Test-StrictVersion $latest) -and (Compare-StrictVersion $Version $latest) -le 0) {
                Stop-Publish ('{0} {1} is not newer than {2}, the latest {1} version on {3}; release a higher version' -f $Version, $p, $latest, $script:TargetName)
            }
        }
        Write-KLog 'INFO' $ns ('target={0} platform={1} latest={2} upload={3} source="{4}"' -f $script:TargetName, $p, $latest, $Version, $(if ($null -ne $catalog) { $catalog.Source } else { 'dry run' }))
        if ($t.Transport -eq 'local') {
            if (Test-Path -LiteralPath (Join-Path (Join-Path $root $p) $Version)) {
                Stop-Publish ('{0} already exists in the update root; a version is placed once (withdraw it with YANKED, release a higher version)' -f (Join-Path (Join-Path $root $p) $Version))
            }
        }
        else {
            $exists = Invoke-Remote -SshHost $t.SshHost -Command ("if test -e '{0}/{1}/{2}'; then echo present; else echo absent; fi" -f $remoteRoot, $p, $Version)
            if (-not $exists.DryRun) {
                $answerLine = ''
                if ($exists.Lines.Count -gt 0) { $answerLine = $exists.Lines[0].Trim() }
                if ($exists.Code -ne 0 -or ($answerLine -ne 'present' -and $answerLine -ne 'absent')) { Stop-Publish ('ssh {0} failed (exit {1})' -f $t.SshHost, $exists.Code) }
                elseif ($answerLine -eq 'present') {
                    Stop-Publish ('{0}/{1}/{2} already exists on {3}; a version is placed once (withdraw it with YANKED, release a higher version)' -f $root, $p, $Version, $script:TargetName)
                }
            }
        }
    }
    if ($DryRun) {
        Write-Host ('  dry-run> (asks to type {0} unless -Yes)' -f $Version) -ForegroundColor Cyan
    }
    elseif (-not $Yes) {
        $typed = Read-Host ('Type {0} to make it the latest {1} version on {2}, offered to every App there' -f $Version, ($script:Platforms -join ' and '), $script:TargetName)
        if ($null -eq $typed -or $typed.Trim() -cne $Version) { Stop-Publish 'not confirmed; nothing was uploaded' }
    }

    # 3. copy under a temporary name, then rename without replacing anything
    foreach ($p in $script:Platforms) {
        $src = $dirs[$p]
        $incomingName = '.incoming-' + $Version
        if ($t.Transport -eq 'local') {
            $pdir = Join-Path $root $p
            $incoming = Join-Path $pdir $incomingName
            $dst = Join-Path $pdir $Version
            if ($DryRun) {
                Show-DryRun 'Copy-Item' @('-Recurse', $src, $incoming)
                Show-DryRun 'Rename-Item' @($incoming, $Version)
            }
            else {
                New-Item -ItemType Directory -Force -Path $pdir | Out-Null
                if (Test-Path -LiteralPath $incoming) { Remove-Item -LiteralPath $incoming -Recurse -Force }
                Copy-Item -LiteralPath $src -Destination $incoming -Recurse
                [System.IO.Directory]::Move($incoming, $dst)
            }
        }
        else {
            $rp = '{0}/{1}' -f $remoteRoot, $p
            $r = Invoke-Remote -SshHost $t.SshHost -Command ("mkdir -p -- '{0}' && rm -rf -- '{0}/{1}'" -f $rp, $incomingName)
            if ($r.Code -ne 0) { Stop-Publish ('cannot prepare {0} on {1} (exit {2})' -f $rp, $script:TargetName, $r.Code); return }
            $code = Invoke-Native -Exe 'scp' -Arguments ($SshOptions + @('-r', '-q', $Version, ('{0}:{1}/{2}' -f $t.SshHost, $rp, $incomingName))) -WorkDir (Split-Path -Parent $src)
            if ($code -ne 0) { Stop-Publish ('scp to {0} failed (exit {1}); the copy stays under {2}, which kunlun-system ignores' -f $script:TargetName, $code, $incomingName); return }
            $r = Invoke-Remote -SshHost $t.SshHost -Command ("test ! -e '{0}/{1}' && mv -n -T -- '{0}/{2}' '{0}/{1}' && test -d '{0}/{1}' && test ! -e '{0}/{2}'" -f $rp, $Version, $incomingName)
            if ($r.Code -ne 0) { Stop-Publish ('renaming {0}/{1} to {2} on {3} failed (exit {4}); nothing was replaced' -f $rp, $incomingName, $Version, $script:TargetName, $r.Code); return }
        }
        $script:Placed += $p
        if (-not $DryRun) { Write-KLog 'INFO' $ns ('placed={0}/{1} target={2}' -f $p, $Version, $script:TargetName) }
    }

    # 4. rescan and check what kunlun-system offers now
    $answer = Invoke-Admin -T $t -Rescan
    if ($answer.Code -eq -1) { return }
    $after = $null
    if ($answer.Code -eq 200) { $after = ConvertFrom-Catalog -Text $answer.Body -Source 'rescan' }
    if ($null -eq $after) {
        $why = $answer.Problem
        if (-not $why) { $why = 'HTTP ' + $answer.Code }
        if ($t.Transport -eq 'local') {
            Write-KLog 'WARN' $ns ('msg="no rescan: {0}; a cluster started later scans the root itself (start-all), then check GET {1}/admin/client-update"' -f $why, $t.Admin)
            return
        }
        Stop-Publish ('the rescan on {0} failed: {1}; the version is in place, check GET {2}/admin/client-update there' -f $script:TargetName, $why, $t.Admin)
        return
    }
    $failed = 0
    foreach ($p in $script:Platforms) {
        $pc = $null
        if ($after.Platforms.ContainsKey($p)) { $pc = $after.Platforms[$p] }
        if ($null -ne $pc -and $pc.Latest -ceq $Version) {
            Write-KLog 'INFO' $ns ('target={0} platform={1} latest={2} offered=yes' -f $script:TargetName, $p, $Version)
            continue
        }
        $reason = 'not seen by the scan; is the root of this kunlun-system the one uploaded to?'
        if ($null -ne $pc -and $pc.Skipped.ContainsKey($Version)) { $reason = $pc.Skipped[$Version] }
        elseif ($null -ne $pc -and $pc.Error) { $reason = $pc.Error }
        $latestNow = 'none'
        if ($null -ne $pc -and $pc.Latest) { $latestNow = $pc.Latest }
        if ($t.Transport -eq 'local') {
            Write-KLog 'WARN' $ns ('msg="the local kunlun-system does not offer it" platform={0} latest={1} reason="{2}"' -f $p, $latestNow, $reason)
        }
        else {
            Write-KLog 'ERROR' $ns ('platform={0} latest={1} reason="{2}"' -f $p, $latestNow, $reason)
            $failed++
        }
    }
    if ($failed -gt 0) {
        Stop-Publish ('kunlun-system on {0} does not offer {1} for {2} platform(s); the reasons are above, the directories stay in place' -f $script:TargetName, $Version, $failed)
        return
    }
    $script:Offered = $true
    Write-KLog 'INFO' 'publish.done' ('msg="offered: Apps there see it under Settings > About > Check for updates" version={0} target={1} platforms="{2}"' -f $Version, $script:TargetName, ($script:Platforms -join ','))
}

# ---------------------------------------------------------------- announcement
# -Announce: app_release_available with the version, an instant notice to the trading clients online on the
# target, sent by kunlun-system announce on the target's host (its loopback administration interface). Every
# failure only warns: the release is in place either way.
function Invoke-ReleaseAnnouncement {
    $t = $UploadTargets[$script:TargetName]
    $ns = 'publish.announce'
    $cliArgs = New-KunlunAnnounceSendArgs -Code 'app_release_available' -Params @('version=' + $Version) -Audience 'clients' -RequestId (Get-KunlunAnnounceRequestId -Prefix 'release')
    Write-KLog 'INFO' $ns ('target={0} code=app_release_available version={1} audience=clients operator={2}' -f $script:TargetName, $Version, (Get-KunlunAnnounceOperator))
    if ($t.Transport -eq 'local') {
        $exe = Resolve-KunlunSystemExe -RepoRoot $RepoRoot
        if ($DryRun) { Show-DryRun $exe $cliArgs; return }
        $rc = 90
        if (Test-KunlunSystemHealth) {
            if (Test-Path -LiteralPath $exe -PathType Leaf) { $rc = Invoke-KunlunAnnounceExe -Exe $exe -Arguments $cliArgs }
            else {
                Write-KLog 'WARN' $ns ('msg="kunlun-system binary not found" path="{0}"' -f $exe)
                $rc = 91
            }
        }
        Write-KunlunAnnounceResult -Namespace $ns -Step 'release' -Code $rc -Where 'this machine'
        return
    }
    $r = Invoke-Remote -SshHost $t.SshHost -Command (ConvertTo-KunlunAnnounceRemoteCommand -Repo $t.Repo -CliArgs $cliArgs) -Stream
    if ($DryRun) { return }
    Write-KunlunAnnounceResult -Namespace $ns -Step 'release' -Code $r.Code -Where $t.SshHost
}

# ---------------------------------------------------------------- options
$showHelp = [bool]$Help
$unknown = @()
if ($null -ne $ExtraArgs) {
    foreach ($a in $ExtraArgs) {
        if ($a -eq '--help') { $showHelp = $true } else { $unknown += $a }
    }
}
if ($showHelp) {
    Get-Help -Name $PSCommandPath -Detailed | Out-String -Width 120
    exit 0
}

function Exit-Usage {
    param([string]$Message)
    Write-KLog 'ERROR' 'publish.args' ('msg="{0}"' -f $Message)
    exit 2
}

if ($unknown.Count -gt 0) { Exit-Usage ('unknown argument: {0}; see -Help' -f ($unknown -join ' ')) }
if (-not $Version) { Exit-Usage '-Version X.Y.Z is required' }
if (-not (Test-StrictVersion $Version)) { Exit-Usage ('-Version must be MAJOR.MINOR.PATCH without leading zeros, for example 0.0.2; got {0}' -f $Version) }
if ($Build -and $Upload) { Exit-Usage 'pass -Build or -Upload, not both: uploading is a separate decision made after the build' }
if (-not $Build -and -not $Upload) { Exit-Usage 'pass -Build (build, sign and verify here) or -Upload (place a signed build on a target)' }

$stepList = Split-List $Step
$platformList = Split-List $Platform
$script:PubList = @()
foreach ($p in (Split-List $PubFile)) {
    $full = Resolve-UserPath $p
    if (-not (Test-Path -LiteralPath $full -PathType Leaf)) { Exit-Usage ('-PubFile not found: {0}' -f $full) }
    $script:PubList += $full
}

if ($Build) {
    $misplaced = @()
    foreach ($opt in @(@('-Target', $Target), @('-Platform', ($platformList -join ',')), @('-LocalRoot', $LocalRoot), @('-AdminJson', $AdminJson))) {
        if ($opt[1]) { $misplaced += $opt[0] }
    }
    if ($Yes) { $misplaced += '-Yes' }
    if ($Announce) { $misplaced += '-Announce' }
    if ($misplaced.Count -gt 0) { Exit-Usage ('only with -Upload: {0}' -f ($misplaced -join ', ')) }
    if ($stepList.Count -eq 0 -or $stepList -contains 'all') { $stepList = $AllSteps }
    foreach ($s in $stepList) {
        if ($AllSteps -cnotcontains $s) { Exit-Usage ('unknown -Step {0}; use {1} or all' -f $s, ($AllSteps -join ', ')) }
    }
    $script:Steps = @($AllSteps | Where-Object { $stepList -ccontains $_ })
    if ($SkipMac) { $script:Steps = @($script:Steps | Where-Object { $_ -ne 'mac' }) }
    if ($script:Steps.Count -eq 0) { Exit-Usage 'no step left to run (-Step mac with -SkipMac)' }
    if ($SkipMac -and $MacHost) { Exit-Usage '-MacHost belongs to the mac step, which -SkipMac leaves out' }
    if (-not $MacHost) { $MacHost = Get-KunlunReleaseValue $ReleaseLocal 'MacHost' }
    if ($script:Steps -contains 'mac') {
        if (-not $MacHost) { Exit-Usage 'the mac step needs the macOS build host: pass -MacHost user@host, set MacHost in scripts\dev\release.local.ps1, or leave the step out with -SkipMac' }
        if ($MacHost -cnotmatch '^[A-Za-z0-9._@-]+\z') { Exit-Usage ('the macOS build host {0} has characters other than A-Z a-z 0-9 . _ - @' -f $MacHost) }
    }
    if (-not $KeyFile) { $KeyFile = Get-KunlunReleaseValue $ReleaseLocal 'KeyFile' }
    $script:KeyFull = ''
    if ($KeyFile) { $script:KeyFull = Resolve-UserPath $KeyFile }
    elseif ($script:Steps -contains 'sign') { Exit-Usage 'the sign step needs the update signing key: pass -KeyFile or set KeyFile in scripts\dev\release.local.ps1' }
    $caSource = Resolve-AppConnectionCaSource -RepoRoot $RepoRoot -ProfileName 'release' -Ca $Ca
    $script:CaFull = $caSource.Path
    $script:CaOrigin = $caSource.Origin
    if ($PasswordStdin -and ($script:Steps -contains 'sign') -and -not $DryRun -and -not [Console]::IsInputRedirected) {
        Exit-Usage '-PasswordStdin reads the password from redirected standard input; without it the password is asked on the terminal'
    }
}
else {
    $misplaced = @()
    if ($stepList.Count -gt 0) { $misplaced += '-Step' }
    if ($SkipMac) { $misplaced += '-SkipMac' }
    if ($MacHost) { $misplaced += '-MacHost' }
    if ($KeyFile) { $misplaced += '-KeyFile' }
    if ($Ca) { $misplaced += '-Ca' }
    if ($AllowExpiringCa) { $misplaced += '-AllowExpiringCa' }
    if ($PasswordStdin) { $misplaced += '-PasswordStdin' }
    if ($misplaced.Count -gt 0) { Exit-Usage ('only with -Build: {0}' -f ($misplaced -join ', ')) }
    if (-not $Target) { Exit-Usage ('-Target is required with -Upload: local, or a target of the release settings ({0})' -f (Format-KunlunReleaseTargetNames $UploadTargets)) }
    if (-not $UploadTargets.Contains($Target)) { Exit-Usage ('unknown -Target {0}; targets: local, {1}' -f $Target, (Format-KunlunReleaseTargetNames $UploadTargets)) }
    $script:TargetName = $Target
    if ($platformList.Count -eq 0) { $platformList = $AllPlatforms }
    foreach ($p in $platformList) {
        if ($AllPlatforms -cnotcontains $p) { Exit-Usage ('unknown -Platform {0}; use windows, macos or both' -f $p) }
    }
    $script:Platforms = @($AllPlatforms | Where-Object { $platformList -ccontains $_ })
    if ($LocalRoot -and $Target -ne 'local') { Exit-Usage '-LocalRoot belongs to -Target local' }
    $script:LocalRootFull = ''
    if ($UploadTargets[$Target].Transport -eq 'local') {
        if ($LocalRoot) { $script:LocalRootFull = Resolve-UserPath $LocalRoot }
        elseif ([System.IO.Path]::IsPathRooted($UploadTargets[$Target].Root)) { $script:LocalRootFull = $UploadTargets[$Target].Root }
        else { $script:LocalRootFull = Join-Path $RepoRoot $UploadTargets[$Target].Root }
    }
    elseif ($UploadTargets[$Target].Root -cnotmatch '^[A-Za-z0-9._/~-]+\z' -or $UploadTargets[$Target].SshHost -cnotmatch '^[A-Za-z0-9._@-]+\z' -or $UploadTargets[$Target].Repo -cnotmatch '^[A-Za-z0-9._/-]+\z') {
        Exit-Usage ('target {0} of the release settings has a host, root or repository with characters other than A-Z a-z 0-9 . _ / ~ - @' -f $Target)
    }
    if ($AdminJson) {
        if (-not $DryRun) { Exit-Usage '-AdminJson is for rehearsals with -DryRun; a real upload asks the target' }
        $script:AdminJsonFull = Resolve-UserPath $AdminJson
        if (-not (Test-Path -LiteralPath $script:AdminJsonFull -PathType Leaf)) { Exit-Usage ('-AdminJson not found: {0}' -f $script:AdminJsonFull) }
    }
}

if (-not $LayoutDir) { $LayoutDir = Join-Path $RepoRoot 'dist\updates' }
$script:LayoutFull = Resolve-UserPath $LayoutDir
$script:DistFull = Split-Path -Parent $script:LayoutFull

# ---------------------------------------------------------------- run
if ($DryRun) { Write-KLog 'INFO' 'publish.dry' 'msg="dry run: commands are printed, local read-only checks run"' }

if ($Build) {
    Write-KLog 'INFO' 'publish.build' ('version={0} steps="{1}" layout="{2}" mac={3} ca="{4}" ca_source={5}' -f $Version, ($script:Steps -join ','), $script:LayoutFull, $(if ($SkipMac) { 'skipped' } else { $MacHost }), $script:CaFull, $script:CaOrigin)
    $current = ''
    try {
        foreach ($s in $script:Steps) {
            $current = $s
            $script:Ns = 'publish.' + $s
            Write-KLog 'INFO' $script:Ns 'msg="step start"'
            switch ($s) {
                'checks' { Invoke-StepChecks }
                'windows' { Invoke-StepWindows }
                'mac' { Invoke-StepMac }
                'sign' { Invoke-StepSign }
                'verify' { Invoke-StepVerify }
            }
            Write-KLog 'INFO' $script:Ns 'msg="step done"'
        }
    }
    catch {
        $rest = @($script:Steps | Select-Object -Skip ([Array]::IndexOf($script:Steps, $current)))
        $again = '.\scripts\dev\publish-update.ps1 -Version {0} -Build -Step {1}' -f $Version, ($rest -join ',')
        if ($SkipMac) { $again += ' -SkipMac' }
        if ($Ca) { $again += ' -Ca ' + $script:CaFull }
        if ($AllowExpiringCa) { $again += ' -AllowExpiringCa' }
        if ($_.Exception.Data['publish']) {
            Write-KLog 'ERROR' ('publish.' + $current) ('msg="{0}"' -f $_.Exception.Message)
        }
        else {
            Write-KLog 'ERROR' ('publish.' + $current) ('msg="unexpected error: {0}" at="{1}"' -f $_.Exception.Message, $_.InvocationInfo.PositionMessage.Replace("`r", ' ').Replace("`n", ' '))
        }
        Write-KLog 'ERROR' 'publish.failed' ('step={0} rerun="{1}" note="add the other options of this run"' -f $current, $again)
        exit 1
    }
}
else {
    Write-KLog 'INFO' 'publish.upload' ('version={0} target={1} platforms="{2}" layout="{3}" announce={4}' -f $Version, $script:TargetName, ($script:Platforms -join ','), $script:LayoutFull, $(if ($Announce) { 'yes' } else { 'no' }))
    try {
        Invoke-Upload
    }
    catch {
        if ($_.Exception.Data['publish']) {
            Write-KLog 'ERROR' 'publish.upload' ('msg="{0}"' -f $_.Exception.Message)
        }
        else {
            Write-KLog 'ERROR' 'publish.upload' ('msg="unexpected error: {0}" at="{1}"' -f $_.Exception.Message, $_.InvocationInfo.PositionMessage.Replace("`r", ' ').Replace("`n", ' '))
        }
        $left = @($script:Platforms | Where-Object { $script:Placed -notcontains $_ })
        if ($script:Placed.Count -gt 0) {
            Write-KLog 'ERROR' 'publish.failed' ('placed="{0}" rerun="{1}"' -f ($script:Placed -join ','),
                ('.\scripts\dev\publish-update.ps1 -Version {0} -Upload -Target {1} -Platform {2}' -f $Version, $script:TargetName, ($left -join ',')))
        }
        else {
            Write-KLog 'ERROR' 'publish.failed' ('placed=none msg="nothing was uploaded" rerun="{0}"' -f ('.\scripts\dev\publish-update.ps1 -Version {0} -Upload -Target {1} -Platform {2}' -f $Version, $script:TargetName, ($script:Platforms -join ',')))
        }
        exit 1
    }
    if ($Announce) {
        if ($script:Offered -or $DryRun) {
            try { Invoke-ReleaseAnnouncement }
            catch { Write-KLog 'WARN' 'publish.announce' ('msg="not announced: {0}"' -f $_.Exception.Message) }
        }
        else {
            Write-KLog 'WARN' 'publish.announce' 'msg="not announced: the version is not offered yet"'
        }
    }
}

if ($DryRun) {
    if ($script:Problems -gt 0) {
        Write-KLog 'ERROR' 'publish.dry' ('msg="dry run found {0} problem(s); a real run stops at the first"' -f $script:Problems)
        exit 1
    }
    Write-KLog 'INFO' 'publish.dry' 'msg="dry run found no problem"'
}
exit 0
