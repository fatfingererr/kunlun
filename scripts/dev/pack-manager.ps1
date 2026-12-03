<#
.SYNOPSIS
    Packages kunlun-manager-app with a connection profile and its CA certificate as an NSIS installer and a portable zip, both unsigned (Windows PowerShell 5.1+).

.DESCRIPTION
    Output (<target> is the rustc host triple, <version> the version of apps\kunlun-manager-app\src-tauri\Cargo.toml):
      <OutDir>\kunlun-manager-app-<version>-<target>[-dev]\
        kunlun-manager-app.exe      the App (window and Tauri shell in one executable; needs Microsoft Edge WebView2)
        connection.env              connection settings of the profile (gateway address, backup ports, where the CA
                                    certificate is, and KUNLUN_MANAGER_DIRECT_ADDR when the file sets one)
        certs\ca.pem                gateway CA certificate of the profile (or -Ca); not with -Profile none
        connection.env.example      template of connection.env, only with -Profile none
        certs\README.md             what to do when the CA certificate is missing or cannot be used
        .env.example, .env          settings template; personal settings, only with -User, -Lang or -Tz
        README.md, README.zh-CN.md, LICENSE, NOTICE
        licenses\LICENSE-shadcn-admin   license of the interface code the window is derived from
        licenses\LICENSE-shadcn-ui      license of the shadcn/ui components of the window
        licenses\THIRD_PARTY_NPM.txt    production npm packages and their licenses (pnpm licenses list --prod)
        licenses\THIRD_PARTY_LICENSES.html  license texts of the Rust crates of the shell (cargo-about)
        SHA256SUMS                  checksums of every file except the protected paths (.env, ca.pem, certs\*.pem)
                                    and SHA256SUMS itself
      <OutDir>\kunlun-manager-app-<version>-<target>[-dev].zip
      <OutDir>\kunlun-manager-app_<version>_x64[-dev]-setup.exe   the NSIS installer from cargo tauri build (installs for the
                                                             current user under %LOCALAPPDATA%, with connection.env and
                                                             certs\ca.pem next to the executable; personal settings
                                                             then go to %APPDATA%\kunlun-manager-app\.env)
      <OutDir>\SHA256SUMS         one line per archive and installer in <OutDir>; the lines of this run are replaced

    Steps: check-versions.ps1 (the manager-app's three version numbers equal [workspace.package] version of the
    root Cargo.toml); the connection file and CA checks; pnpm install --frozen-lockfile; unless -SkipTests: pnpm lint,
    pnpm test, cargo test (in src-tauri); the third-party license lists (THIRD_PARTY_NPM.txt with pnpm licenses
    list, THIRD_PARTY_LICENSES.html with third-party-licenses.ps1 -Scope manager-app, that is cargo-about, installed
    with cargo install --locked cargo-about and checked before anything is built); unless -SkipBuild: cargo tauri
    build --config <overlay> (pnpm build first, then the release build and the NSIS bundle); assemble the portable
    directory; normalize every file except the executable to LF; private-key scan; SHA256SUMS; zip.

    Connection: -Profile release (the default) or dev takes configs\app-connection\<profile>.env, shared with the
    trading App; -ConnectionFile takes another file (for example one with KUNLUN_MANAGER_DIRECT_ADDR). It must have a
    valid KUNLUN_GATEWAY_ADDR and a KUNLUN_TLS_CA that lists certs/ca.pem (an empty one means certs/ca.pem;ca.pem).
    A gateway address that is reachable from the internet in a file that git tracks is refused. -Profile dev names
    the portable package ...-dev and the installer copied to <OutDir> kunlun-manager-app_<version>_x64-dev-setup.exe.

    CA certificate: -Ca, else the profile's: dev takes logs\gateway-dev-ca.pem of the local cluster, release takes
    $env:KUNLUN_RELEASE_CA, else ReleaseCa of scripts\dev\release.local.ps1, else kunlun-ca\ca.pem in the user's
    home directory. Checked before anything is built or written (exit code 2): the file exists; it holds at least
    one CERTIFICATE block and no PRIVATE KEY; every certificate is a CA;
    release only: at least one certificate is valid now and the latest end of validity is at least 30 days away
    (-AllowExpiringCa accepts fewer). The log names the subject, the end of validity in UTC and UTC+08:00, the days
    left and the SHA-256 fingerprint.

    Installer: on Windows Tauri's resource folder is the executable's folder. cargo tauri build gets --config with a
    temporary JSON file that sets bundle.resources to the map of src-tauri\tauri.conf.json plus the connection file
    as connection.env, the CA as certs/ca.pem and the two third-party license lists in licenses/, all in temporary
    folders outside the source tree; the folders are deleted after the run. The build also copies the resources
    next to the release executable (src-tauri\target\release\connection.env and certs\ca.pem). The manager App has
    no online update: a new installer (or portable package) is how a new connection or CA reaches its users. With
    -SkipBuild the installer of an earlier build is copied as it is, with the connection, CA and license lists of
    that build.

    Neutral package: -Profile none builds the packages that are published openly. They carry no connection and no
    CA: no connection.env, no certs\ca.pem, no ca.pem and no .env; instead connection.env.example (the keys of
    configs\app-connection\connection.env.example with a placeholder gateway address, to be replaced as a whole
    by the connection.env of the operator) and certs\README.md; the installer's resources are the same, so it
    installs the template next to the executable and nothing else of the connection. The zip and the installer
    are named as the release profile names them, without a suffix. Refused together with none (exit code 2,
    nothing written): -ConnectionFile, -Ca, -AllowExpiringCa, -User, -Lang, -Tz and -SkipBuild (the installer of
    an earlier build may carry a connection). No connection file or CA is read, so no CA check runs. With the
    zip, <OutDir> receives the zip and the installer only: the package directory is removed afterwards and no
    <OutDir>\SHA256SUMS is written or changed; -NoArchive keeps the directory. Other files of <OutDir>, such as
    the archives of other packages, are left alone.

    Release checks: with -Profile none the tag v<version> must exist and point to HEAD and the working tree must
    be clean, before anything is built (exit code 2); -AllowUntagged turns these into warnings, for trial runs
    whose result must not be published.

    Personal settings: -User, -Lang and -Tz write the portable package's .env with exactly those keys; a password
    and the connection are never written there.

    Private-key scan: no file other than the executable may contain the text "PRIVATE KEY"; the executable and the
    installer may not contain a PEM private-key header ("-----BEGIN ... PRIVATE KEY"). A hit removes the output of
    this run.

    Neither the installer nor the executable is code-signed: Windows SmartScreen may warn on first start; the
    README tells users to compare the SHA-256 checksum first.

    cargo always runs from PowerShell because Git Bash /usr/bin/link shadows MSVC link.exe. Builds use at most
    four parallel jobs (CARGO_BUILD_JOBS=4) to stay within the memory of a workstation. cargo tauri build gets
    --remap-path-prefix flags after the caller's own (scripts\lib\remap-paths.ps1), so the executable carries no
    path of this machine.

    Exit codes: 0 success; 1 build, test or packaging failure (a private key in the package included);
    2 invalid options or inputs (nothing is written).

.PARAMETER OutDir
    Output directory (default: dist in the repository root).

.PARAMETER SkipTests
    Skips pnpm lint, pnpm test and cargo test.

.PARAMETER SkipBuild
    Uses the executable and installer of an earlier cargo tauri build (the installer keeps the connection and CA
    of that build).

.PARAMETER NoArchive
    Creates only the portable directory, without the zip.

.PARAMETER Profile
    Connection profile: release (default), dev (the local cluster of start-all; the portable package name ends
    in -dev) or none (neutral packages without connection and CA; see "Neutral package").

.PARAMETER ConnectionFile
    Connection file to package as connection.env instead of configs\app-connection\<profile>.env; the profile still
    decides the CA source and its checks.

.PARAMETER Ca
    Gateway CA certificate (PEM) to package as certs\ca.pem instead of the profile's.

.PARAMETER AllowExpiringCa
    Accepts a release CA with fewer than 30 days left (a warning instead of a refusal).

.PARAMETER AllowUntagged
    With -Profile none: a missing or misplaced tag v<version> or a working tree that is not clean only warns
    instead of stopping the run. For trial runs; never publish the result.

.PARAMETER User
    Username written as KUNLUN_MANAGER_USER (prefilled in the sign-in form).

.PARAMETER Lang
    Default interface language, en or zh-CN, written as KUNLUN_GUI_LANG.

.PARAMETER Tz
    Display time zone (IANA name such as Asia/Shanghai), written as KUNLUN_GUI_TZ.

.PARAMETER Help
    Shows this help (also -h or --help).

.EXAMPLE
    .\scripts\dev\pack-manager.ps1

.EXAMPLE
    .\scripts\dev\pack-manager.ps1 -Ca <ca-dir>\ca.pem -Lang zh-CN

.EXAMPLE
    .\scripts\dev\pack-manager.ps1 -Profile dev -SkipTests -NoArchive

.EXAMPLE
    .\scripts\dev\pack-manager.ps1 -Profile none
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string]$OutDir = '',
    [switch]$SkipTests,
    [switch]$SkipBuild,
    [switch]$NoArchive,
    [string]$Profile = 'release',
    [string]$ConnectionFile = '',
    [string]$Ca = '',
    [switch]$AllowExpiringCa,
    [switch]$AllowUntagged,
    [string]$User = '',
    [string]$Lang = '',
    [string]$Tz = '',
    [Alias('h')][switch]$Help,
    [Parameter(ValueFromRemainingArguments = $true, DontShow = $true)][string[]]$ExtraArgs
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
. (Join-Path $RepoRoot 'scripts\lib\klog.ps1')
. (Join-Path $PSScriptRoot 'app-connection.ps1')
. (Join-Path $RepoRoot 'scripts\lib\remap-paths.ps1')

$AppDir = Join-Path $RepoRoot 'apps\kunlun-manager-app'
$TauriDir = Join-Path $AppDir 'src-tauri'
$ExeName = 'kunlun-manager-app.exe'
# Package files: source (relative to the repository root), destination (relative to the package)
$PackageFiles = @(
    @('LICENSE', 'LICENSE'),
    @('apps/kunlun-manager-app/package/README.md', 'README.md'),
    @('apps/kunlun-manager-app/package/README.zh-CN.md', 'README.zh-CN.md'),
    @('apps/kunlun-manager-app/package/.env.example', '.env.example'),
    @('apps/kunlun-manager-app/package/certs/README.md', 'certs/README.md'),
    @('NOTICE', 'NOTICE'),
    @('apps/kunlun-manager-app/LICENSE-shadcn-admin', 'licenses/LICENSE-shadcn-admin'),
    @('apps/kunlun-manager-app/LICENSE-shadcn-ui', 'licenses/LICENSE-shadcn-ui')
)

$Utf8NoBom = New-Object System.Text.UTF8Encoding -ArgumentList $false
# Latin-1 maps every byte to one char, so text searches and CRLF rewrites keep UTF-8 and binary content intact
$Latin1 = [System.Text.Encoding]::GetEncoding(28591)
$script:CleanupPaths = @()

# Logs the error, removes the output of this run, and exits with the given code
function Exit-Pack {
    param([int]$Code, [string]$Namespace, [string]$Message)
    Write-KLog 'ERROR' $Namespace $Message
    foreach ($p in $script:CleanupPaths) {
        if (Test-Path -LiteralPath $p) {
            Remove-Item -LiteralPath $p -Recurse -Force -ErrorAction SilentlyContinue
            Write-KLog 'WARN' 'pack.cleanup' ('removed="{0}"' -f $p)
        }
    }
    exit $Code
}

function Resolve-UserPath {
    param([string]$Path)
    return [System.IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path))
}

# A path relative to the repository root when it lies inside it
function Get-ShownPath {
    param([string]$Path)
    $root = $RepoRoot.TrimEnd('\') + '\'
    if ($Path.StartsWith($root, [StringComparison]::OrdinalIgnoreCase)) { return $Path.Substring($root.Length) }
    return $Path
}

function Write-LfText {
    param([string]$Path, [string[]]$Lines)
    [System.IO.File]::WriteAllText($Path, (($Lines -join "`n") + "`n"), $Utf8NoBom)
}

function Get-Sha256 {
    param([string]$Path)
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

# Relative paths ('/' separated, ordinal order) of every file under $Root
function Get-RelativeFiles {
    param([string]$Root)
    $names = @(Get-ChildItem -LiteralPath $Root -Recurse -File -Force | ForEach-Object {
            $_.FullName.Substring($Root.Length + 1).Replace('\', '/')
        })
    [Array]::Sort($names, [StringComparer]::Ordinal)
    return , $names
}

# Whether a package path is protected: personal settings and CA certificates, which SHA256SUMS leaves out
function Test-ProtectedPath {
    param([string]$Path)
    $segments = $Path.ToLowerInvariant().Split('/')
    if ($segments.Count -eq 1) { return (@('.env', 'ca.pem') -ccontains $segments[0]) }
    return ($segments[0] -ceq 'certs' -and $segments[$segments.Count - 1].EndsWith('.pem'))
}

# JSON string literal of $Value: quotes and backslashes escaped, control characters as \u escapes
function ConvertTo-JsonString {
    param([string]$Value)
    $sb = New-Object System.Text.StringBuilder
    [void]$sb.Append('"')
    foreach ($c in $Value.ToCharArray()) {
        $code = [int]$c
        if ($c -ceq [char]'"') { [void]$sb.Append('\"') }
        elseif ($c -ceq [char]'\') { [void]$sb.Append('\\') }
        elseif ($code -lt 0x20 -or $code -eq 0x7F) { [void]$sb.Append(('\u{0:x4}' -f $code)) }
        else { [void]$sb.Append($c) }
    }
    [void]$sb.Append('"')
    return $sb.ToString()
}

# Runs a native command in a directory; a non-zero exit stops the run
function Invoke-Step {
    param([string]$Namespace, [string]$Dir, [string]$Exe, [string[]]$Arguments)
    Write-KLog 'INFO' $Namespace ('cmd="{0} {1}"' -f $Exe, ($Arguments -join ' '))
    Push-Location -LiteralPath $Dir
    try {
        & $Exe @Arguments
        if ($LASTEXITCODE -ne 0) { Exit-Pack 1 $Namespace ('exit={0}' -f $LASTEXITCODE) }
    }
    finally {
        Pop-Location
    }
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
if ($unknown.Count -gt 0) {
    Exit-Pack 2 'pack.args' ('msg="unknown argument: {0}; see -Help"' -f ($unknown -join ' '))
}
if ($env:OS -ne 'Windows_NT') {
    Exit-Pack 2 'pack.args' 'msg="the NSIS installer and the zip are built on Windows only"'
}

if ([string]::IsNullOrEmpty($OutDir)) { $OutDir = Join-Path $RepoRoot 'dist' }
$outFull = Resolve-UserPath $OutDir

if (@('dev', 'release', 'none') -cnotcontains $Profile) {
    Exit-Pack 2 'pack.args' ('msg="-Profile must be dev, release or none" value="{0}"' -f $Profile)
}

# A neutral package carries neither a connection nor a CA nor personal settings
if ($Profile -ceq 'none') {
    $refused = [ordered]@{
        '-ConnectionFile' = $ConnectionFile; '-Ca' = $Ca; '-User' = $User; '-Lang' = $Lang; '-Tz' = $Tz
    }
    foreach ($name in $refused.Keys) {
        if ($refused[$name]) {
            Exit-Pack 2 'pack.args' ('msg="-Profile none is refused together with {0}: a neutral package carries no connection, CA or personal settings"' -f $name)
        }
    }
    if ($AllowExpiringCa) {
        Exit-Pack 2 'pack.args' 'msg="-Profile none is refused together with -AllowExpiringCa: a neutral package carries no CA"'
    }
    if ($SkipBuild) {
        Exit-Pack 2 'pack.args' 'msg="-Profile none is refused together with -SkipBuild: the installer of an earlier build may carry a connection"'
    }
}
if ($User -and $User -cnotmatch '^[A-Za-z0-9._-]{3,32}\z') {
    Exit-Pack 2 'pack.args' ('msg="-User must be 3-32 letters, digits, dots, underscores or hyphens" value="{0}"' -f $User)
}
if ($Lang -and $Lang -cne 'en' -and $Lang -cne 'zh-CN') {
    Exit-Pack 2 'pack.args' ('msg="-Lang must be en or zh-CN" value="{0}"' -f $Lang)
}
if ($Tz -and $Tz -cnotmatch '^[A-Za-z][A-Za-z0-9_+/-]*\z') {
    Exit-Pack 2 'pack.args' ('msg="-Tz must be an IANA time zone name such as Asia/Shanghai" value="{0}"' -f $Tz)
}

if ($AllowUntagged -and $Profile -cne 'none') {
    Exit-Pack 2 'pack.args' 'msg="-AllowUntagged needs -Profile none"'
}

# ---------------------------------------------------------------- connection and CA
$conn = $null
$connFile = ''
$caSource = $null
$caCheck = $null
if ($Profile -cne 'none') {
    if ($ConnectionFile) { $connFile = Resolve-UserPath $ConnectionFile }
    else { $connFile = Get-AppConnectionProfilePath -RepoRoot $RepoRoot -ProfileName $Profile }
    $conn = Test-AppConnectionFile -Path $connFile -RequireCertsCa
    if (-not $conn.Ok) { Exit-Pack 2 'pack.connection' ('msg="{0}" file="{1}"' -f $conn.Problem, $connFile) }
    foreach ($w in $conn.Warnings) { Write-KLog 'WARN' 'pack.connection' ('msg="{0}" file="{1}"' -f $w, $connFile) }
    $guard = Test-AppConnectionTrackedPublicAddress -Path $connFile -HostName $conn.HostName
    if ($guard.Problem) { Exit-Pack 2 'pack.connection' ('msg="{0}" file="{1}"' -f $guard.Problem, $connFile) }
    if ($guard.Warning) { Write-KLog 'WARN' 'pack.connection' ('msg="{0}"' -f $guard.Warning) }
    $connBytes = [System.IO.File]::ReadAllBytes($connFile)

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
        Exit-Pack 2 'pack.ca' ('msg="{0}" path="{1}" source={2}' -f $msg, $caSource.Path, $caSource.Origin)
    }
    foreach ($w in $caCheck.Warnings) { Write-KLog 'WARN' 'pack.ca' ('msg="{0}"' -f $w) }
    $caBytes = $Latin1.GetBytes($Latin1.GetString([System.IO.File]::ReadAllBytes($caSource.Path)).Replace("`r`n", "`n"))
}

foreach ($f in $PackageFiles) {
    if (-not (Test-Path -LiteralPath (Join-Path $RepoRoot $f[0]) -PathType Leaf)) {
        Exit-Pack 1 'pack.args' ('msg="package source missing" path="{0}"' -f (Join-Path $RepoRoot $f[0]))
    }
}
$connExample = Join-Path $RepoRoot 'configs/app-connection/connection.env.example'
if ($Profile -ceq 'none' -and -not (Test-Path -LiteralPath $connExample -PathType Leaf)) {
    Exit-Pack 1 'pack.args' ('msg="package source missing" path="{0}"' -f $connExample)
}
foreach ($tool in @('pnpm', 'cargo')) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
        Exit-Pack 1 'pack.build' ('msg="{0} not found"' -f $tool)
    }
}
& (Join-Path $PSScriptRoot 'third-party-licenses.ps1') -Check
if ($LASTEXITCODE -ne 0) {
    Exit-Pack 1 'pack.licenses' 'msg="cargo-about is needed for licenses\THIRD_PARTY_LICENSES.html"'
}

# ---------------------------------------------------------------- version and target
& (Join-Path $PSScriptRoot 'check-versions.ps1')
if ($LASTEXITCODE -ne 0) {
    Exit-Pack 1 'pack.version' 'msg="the version numbers of the repository differ; see check-versions.ps1"'
}
$tomlText = [System.IO.File]::ReadAllText((Join-Path $TauriDir 'Cargo.toml'), [System.Text.Encoding]::UTF8)
$verMatch = [regex]::Match($tomlText, '(?ms)^\[package\][^\[]*?^version\s*=\s*"([^"]+)"')
if (-not $verMatch.Success) {
    Exit-Pack 1 'pack.version' 'msg="cannot read [package] version from src-tauri/Cargo.toml"'
}
$Version = $verMatch.Groups[1].Value
$Target = ''
foreach ($line in (& rustc -vV)) {
    if ($line -match '^host:\s*(\S+)') { $Target = $Matches[1] }
}
if (-not $Target) { Exit-Pack 1 'pack.version' 'msg="cannot read the host triple from rustc -vV"' }

# ---------------------------------------------------------------- release checks
if ($Profile -ceq 'none') {
    $tagName = 'v' + $Version
    $releaseProblems = @()
    if (-not (Get-Command git -ErrorAction SilentlyContinue)) {
        $releaseProblems += 'git not found, so the tag and the working tree cannot be checked'
    }
    else {
        Push-Location -LiteralPath $RepoRoot
        try {
            $headHash = @(& git rev-parse --verify -q HEAD 2>$null)
            if ($LASTEXITCODE -ne 0 -or $headHash.Count -eq 0) {
                $releaseProblems += 'the repository has no HEAD commit'
            }
            else {
                $statusLines = @(& git status --porcelain 2>$null)
                if ($LASTEXITCODE -ne 0 -or $statusLines.Count -gt 0) {
                    $releaseProblems += ('the working tree is not clean ({0} entries in git status --porcelain)' -f $statusLines.Count)
                }
                $tagHash = @(& git rev-parse --verify -q ('refs/tags/' + $tagName + '^{commit}') 2>$null)
                if ($LASTEXITCODE -ne 0 -or $tagHash.Count -eq 0) {
                    $releaseProblems += ('tag {0} does not exist' -f $tagName)
                }
                elseif ([string]$tagHash[0] -cne [string]$headHash[0]) {
                    $releaseProblems += ('tag {0} does not point to HEAD' -f $tagName)
                }
            }
        }
        finally { Pop-Location }
    }
    foreach ($p in $releaseProblems) {
        if ($AllowUntagged) {
            Write-KLog 'WARN' 'pack.release' ('msg="{0}; allowed by -AllowUntagged, never publish this package"' -f $p)
        }
        else {
            Write-KLog 'ERROR' 'pack.release' ('msg="{0}"' -f $p)
        }
    }
    if ($releaseProblems.Count -gt 0 -and -not $AllowUntagged) {
        Exit-Pack 2 'pack.release' 'msg="release checks failed; commit, tag v<version> on HEAD, or pass -AllowUntagged for a trial run"'
    }
    Write-KLog 'INFO' 'pack.release' ('problems={0}' -f $releaseProblems.Count)
}

# ---------------------------------------------------------------- test and build
$env:CARGO_BUILD_JOBS = '4'
$env:CARGO_INCREMENTAL = '0'
Invoke-Step 'pack.install' $AppDir 'pnpm' @('install', '--frozen-lockfile')
if (-not $SkipTests) {
    Invoke-Step 'pack.lint' $AppDir 'pnpm' @('lint')
    Invoke-Step 'pack.test' $AppDir 'pnpm' @('test')
    Invoke-Step 'pack.test' $TauriDir 'cargo' @('test', '--locked', '-j', '4')
}

# Third-party licenses, for the installer and the portable package: the production npm packages compiled into the
# window, and the license texts of the shell's crates
$licStage = Join-Path ([System.IO.Path]::GetTempPath()) ('kunlun-pack-manager-licenses-' + [Guid]::NewGuid().ToString('N'))
$script:CleanupPaths += $licStage
New-Item -ItemType Directory -Force -Path $licStage | Out-Null
Push-Location -LiteralPath $AppDir
try {
    $npm = & pnpm licenses list --prod --long | Out-String
    if ($LASTEXITCODE -ne 0) { Exit-Pack 1 'pack.licenses' ('msg="pnpm licenses list failed" exit={0}' -f $LASTEXITCODE) }
}
finally { Pop-Location }
$licNpm = Join-Path $licStage 'THIRD_PARTY_NPM.txt'
Write-LfText -Path $licNpm -Lines @(
    'npm packages compiled into the kunlun-manager-app window (pnpm licenses list --prod --long).', '',
    $npm.TrimEnd().Replace("`r`n", "`n"))
& (Join-Path $PSScriptRoot 'third-party-licenses.ps1') -OutDir $licStage -Scope manager-app
if ($LASTEXITCODE -ne 0) { Exit-Pack 1 'pack.licenses' 'msg="THIRD_PARTY_LICENSES.html could not be generated"' }
$licRust = Join-Path $licStage 'THIRD_PARTY_LICENSES.html'
$licenseFiles = @(
    @($licNpm, 'licenses/THIRD_PARTY_NPM.txt'),
    @($licRust, 'licenses/THIRD_PARTY_LICENSES.html')
)

if (-not $SkipBuild) {
    # The installer's resources: the map of tauri.conf.json plus the connection file and the CA, from a folder
    # outside the source tree that the build reads once
    $conf = [System.IO.File]::ReadAllText((Join-Path $TauriDir 'tauri.conf.json'), $Utf8NoBom) | ConvertFrom-Json
    $resources = $conf.bundle.resources
    if ($null -eq $resources -or $resources -is [System.Array]) {
        Exit-Pack 1 'pack.build' 'msg="bundle.resources of src-tauri\tauri.conf.json must be a map of source to destination"'
    }
    $stage = Join-Path ([System.IO.Path]::GetTempPath()) ('kunlun-pack-manager-' + [Guid]::NewGuid().ToString('N'))
    $script:CleanupPaths += $stage
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    $stageConn = Join-Path $stage 'connection.env'
    $stageCa = Join-Path $stage 'ca.pem'
    if ($Profile -cne 'none') {
        [System.IO.File]::WriteAllBytes($stageConn, $Latin1.GetBytes($Latin1.GetString($connBytes).Replace("`r`n", "`n")))
        [System.IO.File]::WriteAllBytes($stageCa, $caBytes)
    }
    else {
        $stageConn = Join-Path $stage 'connection.env.example'
        [System.IO.File]::WriteAllBytes($stageConn, $Latin1.GetBytes($Latin1.GetString([System.IO.File]::ReadAllBytes($connExample)).Replace("`r`n", "`n")))
    }
    $entries = @()
    $added = @('connection.env', 'connection.env.example', 'certs/ca.pem') + @($licenseFiles | ForEach-Object { $_[1] })
    foreach ($prop in $resources.PSObject.Properties) {
        if ($added -ccontains [string]$prop.Value) { continue }
        $entries += ('      {0}: {1}' -f (ConvertTo-JsonString $prop.Name), (ConvertTo-JsonString ([string]$prop.Value)))
    }
    if ($Profile -cne 'none') {
        $entries += ('      {0}: "connection.env"' -f (ConvertTo-JsonString $stageConn.Replace('\', '/')))
        $entries += ('      {0}: "certs/ca.pem"' -f (ConvertTo-JsonString $stageCa.Replace('\', '/')))
    }
    else {
        $entries += ('      {0}: "connection.env.example"' -f (ConvertTo-JsonString $stageConn.Replace('\', '/')))
    }
    foreach ($lf in $licenseFiles) {
        $entries += ('      {0}: {1}' -f (ConvertTo-JsonString $lf[0].Replace('\', '/')), (ConvertTo-JsonString $lf[1]))
    }
    $overlay = Join-Path $stage 'tauri.resources.json'
    Write-LfText -Path $overlay -Lines (@('{', '  "bundle": {', '    "resources": {') + ($entries -join ",`n") + @('    }', '  }', '}'))
    Write-KLog 'INFO' 'pack.build' ('overlay="{0}" resources={1}' -f $overlay, $entries.Count)
    # The executable carries no path of this machine (scripts\lib\remap-paths.ps1); the tests above run without
    $savedRustflags = $env:CARGO_ENCODED_RUSTFLAGS
    try {
        $env:CARGO_ENCODED_RUSTFLAGS = Get-KunlunRemapRustflags -RepoRoot $RepoRoot -Target $Target
        Invoke-Step 'pack.build' $AppDir 'cargo' @('tauri', 'build', '--config', $overlay)
    }
    finally {
        $env:CARGO_ENCODED_RUSTFLAGS = $savedRustflags
        Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
    }
}
else {
    Write-KLog 'WARN' 'pack.build' 'msg="-SkipBuild: the installer is the one of an earlier cargo tauri build, with the connection.env and CA of that build"'
}

$targetDir = $env:CARGO_TARGET_DIR
if ([string]::IsNullOrEmpty($targetDir)) { $targetDir = Join-Path $TauriDir 'target' }
elseif (-not [System.IO.Path]::IsPathRooted($targetDir)) { $targetDir = Join-Path $TauriDir $targetDir }
$exeSrc = Join-Path $targetDir (Join-Path 'release' $ExeName)
$nsisName = 'kunlun-manager-app_{0}_x64-setup.exe' -f $Version
$nsisSrc = Join-Path $targetDir (Join-Path 'release\bundle\nsis' $nsisName)
foreach ($p in @($exeSrc, $nsisSrc)) {
    if (-not (Test-Path -LiteralPath $p -PathType Leaf)) {
        Exit-Pack 1 'pack.assemble' ('msg="build output not found; run without -SkipBuild" path="{0}"' -f $p)
    }
}

# ---------------------------------------------------------------- assemble
$pkgName = 'kunlun-manager-app-{0}-{1}' -f $Version, $Target
if ($Profile -ceq 'dev') { $pkgName += '-dev' }
$archiveName = $pkgName + '.zip'
New-Item -ItemType Directory -Force -Path $outFull | Out-Null
$pkgDir = Join-Path $outFull $pkgName
$archive = Join-Path $outFull $archiveName
$nsisOutName = $nsisName
if ($Profile -ceq 'dev') { $nsisOutName = 'kunlun-manager-app_{0}_x64-dev-setup.exe' -f $Version }
$nsisOut = Join-Path $outFull $nsisOutName
$script:CleanupPaths = @($pkgDir, $archive, $nsisOut, $licStage)

try {
    Write-KLog 'INFO' 'pack.assemble' ('profile={0} pkg="{1}"' -f $Profile, $pkgDir)
    foreach ($p in @($pkgDir, $archive, $nsisOut)) {
        if (Test-Path -LiteralPath $p) { Remove-Item -LiteralPath $p -Recurse -Force }
    }
    New-Item -ItemType Directory -Force -Path $pkgDir | Out-Null
    $exePath = Join-Path $pkgDir $ExeName
    Copy-Item -LiteralPath $exeSrc -Destination $exePath
    foreach ($f in $PackageFiles) {
        $dst = Join-Path $pkgDir $f[1]
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $dst) | Out-Null
        Copy-Item -LiteralPath (Join-Path $RepoRoot $f[0]) -Destination $dst
    }
    if ($Profile -ceq 'none') {
        # The user replaces this template as a whole by the connection.env of the operator
        Copy-Item -LiteralPath $connExample -Destination (Join-Path $pkgDir 'connection.env.example')
    }
    else {
        # The connection and the CA sit next to the executable, as the installer puts them
        [System.IO.File]::WriteAllBytes((Join-Path $pkgDir 'connection.env'), $connBytes)
        [System.IO.File]::WriteAllBytes((Join-Path $pkgDir 'certs\ca.pem'), $caBytes)
    }

    # Third-party licenses: the lists written before the build, as the installer carries them
    foreach ($lf in $licenseFiles) {
        Copy-Item -LiteralPath $lf[0] -Destination (Join-Path $pkgDir $lf[1])
    }

    # Personal settings: only the keys whose option was given
    $envLines = @()
    if ($User) { $envLines += 'KUNLUN_MANAGER_USER=' + $User }
    if ($Lang) { $envLines += 'KUNLUN_GUI_LANG=' + $Lang }
    if ($Tz) { $envLines += 'KUNLUN_GUI_TZ=' + $Tz }
    if ($envLines.Count -gt 0) {
        $header = @('# kunlun-manager-app settings prepared by pack-manager; README.md explains every key.',
            '# The connection to the server comes from connection.env, not from this file.',
            '# A password is never stored here: the App asks for it at sign-in.')
        Write-LfText -Path (Join-Path $pkgDir '.env') -Lines ($header + $envLines)
        Write-KLog 'INFO' 'pack.assemble' ('prefill="{0}"' -f (($envLines | ForEach-Object { $_.Split('=')[0] }) -join ','))
    }

    # Every file except the executable is text; normalize it to LF
    $converted = 0
    foreach ($rel in (Get-RelativeFiles $pkgDir)) {
        $path = Join-Path $pkgDir $rel
        if ($path -eq $exePath) { continue }
        $text = $Latin1.GetString([System.IO.File]::ReadAllBytes($path))
        if ($text.Contains("`r`n")) {
            [System.IO.File]::WriteAllBytes($path, $Latin1.GetBytes($text.Replace("`r`n", "`n")))
            $converted++
        }
    }
    Write-KLog 'INFO' 'pack.assemble' ('lf_converted={0}' -f $converted)

    # ------------------------------------------------------------ private-key scan
    $pemKey = New-Object System.Text.RegularExpressions.Regex -ArgumentList '-----BEGIN [A-Z0-9 ]*PRIVATE KEY'
    $hits = @()
    foreach ($rel in (Get-RelativeFiles $pkgDir)) {
        $path = Join-Path $pkgDir $rel
        $text = $Latin1.GetString([System.IO.File]::ReadAllBytes($path))
        if ($path -eq $exePath) { $found = $pemKey.IsMatch($text) } else { $found = $text.Contains('PRIVATE KEY') }
        if ($found) { $hits += $rel }
    }
    if ($pemKey.IsMatch($Latin1.GetString([System.IO.File]::ReadAllBytes($nsisSrc)))) { $hits += $nsisOutName }
    if ($hits.Count -gt 0) {
        Exit-Pack 1 'pack.scan' ('msg="private key material found; output removed" files="{0}"' -f ($hits -join ','))
    }
    Write-KLog 'INFO' 'pack.scan' 'private_key=none'

    # ------------------------------------------------------------ checksums
    $sumLines = @()
    foreach ($rel in (Get-RelativeFiles $pkgDir)) {
        if ($rel -ceq 'SHA256SUMS' -or (Test-ProtectedPath $rel)) { continue }
        $sumLines += ('{0}  {1}' -f (Get-Sha256 (Join-Path $pkgDir $rel)), $rel)
    }
    Write-LfText -Path (Join-Path $pkgDir 'SHA256SUMS') -Lines $sumLines

    # ------------------------------------------------------------ archive and installer
    if (-not $NoArchive) {
        # Entries are written one by one so that names use '/' (ZipFile.CreateFromDirectory on .NET Framework
        # writes '\', which other platforms' tools treat as part of the file name)
        Add-Type -AssemblyName System.IO.Compression
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $stream = [System.IO.File]::Open($archive, [System.IO.FileMode]::CreateNew)
        try {
            $zip = New-Object System.IO.Compression.ZipArchive -ArgumentList $stream, ([System.IO.Compression.ZipArchiveMode]::Create)
            try {
                foreach ($rel in (Get-RelativeFiles $pkgDir)) {
                    $null = [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip,
                        (Join-Path $pkgDir $rel), ('{0}/{1}' -f $pkgName, $rel),
                        [System.IO.Compression.CompressionLevel]::Optimal)
                }
            }
            finally { $zip.Dispose() }
        }
        finally { $stream.Dispose() }
        Write-KLog 'INFO' 'pack.archive' ('archive="{0}"' -f $archive)
    }
    Copy-Item -LiteralPath $nsisSrc -Destination $nsisOut
    Write-KLog 'INFO' 'pack.installer' ('installer="{0}"' -f $nsisOut)

    # A neutral package leaves only its zip and installer in <OutDir>: the package directory is removed, and
    # no <OutDir>\SHA256SUMS is written (the publisher checksums all archives together)
    if ($Profile -ceq 'none' -and -not $NoArchive) { Remove-Item -LiteralPath $pkgDir -Recurse -Force }

    # <OutDir>\SHA256SUMS keeps one line per archive or installer; this run replaces its own lines
    if ($Profile -cne 'none') {
        $sumsPath = Join-Path $outFull 'SHA256SUMS'
        $byName = New-Object 'System.Collections.Generic.Dictionary[string,string]' -ArgumentList ([StringComparer]::Ordinal)
        if (Test-Path -LiteralPath $sumsPath -PathType Leaf) {
            foreach ($line in [System.IO.File]::ReadAllLines($sumsPath)) {
                if ($line -match '^[0-9A-Fa-f]{64} [ *](.+)$') { $byName[$Matches[1]] = $line }
            }
        }
        $null = $byName.Remove($archiveName)
        if (-not $NoArchive) { $byName[$archiveName] = '{0}  {1}' -f (Get-Sha256 $archive), $archiveName }
        $byName[$nsisOutName] = '{0}  {1}' -f (Get-Sha256 $nsisOut), $nsisOutName
        $names = [string[]]@($byName.Keys)
        [Array]::Sort($names, [StringComparer]::Ordinal)
        Write-LfText -Path $sumsPath -Lines @($names | ForEach-Object { $byName[$_] })
    }
}
catch {
    Exit-Pack 1 'pack.assemble' ('msg="{0}"' -f $_.Exception.Message)
}

Remove-Item -LiteralPath $licStage -Recurse -Force -ErrorAction SilentlyContinue

if ($Profile -ceq 'none') {
    Write-KLog 'INFO' 'pack.connection' 'profile=none connection=none ca=none template=connection.env.example installer=built'
}
else {
    $backupShown = $conn.BackupPorts
    if (-not $backupShown) { $backupShown = 'default' }
    $installerConn = 'built'
    if ($SkipBuild) { $installerConn = 'earlier_build' }
    Write-KLog 'INFO' 'pack.connection' ('profile={0} file="{1}" sha256={2} addr={3} backup_ports={4} installer={5}' -f $Profile, (Get-ShownPath $connFile), $conn.Sha256, $conn.Addr, $backupShown, $installerConn)
    Write-KLog 'INFO' 'pack.ca' ('{0} source={1} packaged=certs/ca.pem' -f $caCheck.Summary, $caSource.Origin)
}
Write-KLog 'INFO' 'pack.done' ('version={0} target={1} profile={2} dir="{3}" installer="{4}"' -f $Version, $Target, $Profile, $pkgDir, $nsisOut)
