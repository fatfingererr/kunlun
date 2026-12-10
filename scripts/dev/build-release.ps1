<#
.SYNOPSIS
    Builds a release and packages it as a deployment directory and archive (Windows PowerShell 5.1+).

.DESCRIPTION
    Output:
      dist\kunlun-<version>-<target>\
        bin\       kunlun-gateway, kunlun-dispatch, kunlun-account, kunlun-order, kunlun-quote,
                   kunlun-reply, kunlun-system, kunlun-data, kunlun-position, kunlun-cli, kunlun-secret, risk-wal
        configs\   repository configs (templates and shared data; adjust for production per docs\deployment.md)
        deploy\    systemd units, Compose overrides, and deployment documentation
        scripts\utils\  operator helpers (tail-color.sh for colored log viewing)
        licenses\THIRD_PARTY_LICENSES.html  license texts of the Rust crates the binaries are built from
        .env.example  template of the per-host .env (host addresses and client secrets)
        README.md, LICENSE, NOTICE, DISCLAIMER.md, DISCLAIMER.zh-CN.md, DISCLAIMER.zh-TW.md
      dist\kunlun-<version>-<target>.zip for Windows targets or .tar.gz for other targets (requires tar.exe)

    <version> comes from [workspace.package] in the root Cargo.toml; <target> is the rustc target triple.
    Packaging normalizes *.sh, *.service, and *.toml files to LF.

    THIRD_PARTY_LICENSES.html comes from scripts\dev\third-party-licenses.ps1 (cargo-about, which must be
    installed: cargo install --locked cargo-about; checked before the build); with -Docker it is the one the
    builder stage of the Dockerfile generated.

    cargo always runs from this PowerShell script because Git Bash /usr/bin/link shadows MSVC link.exe. The cargo
    build gets --remap-path-prefix flags after the caller's own (scripts\lib\remap-paths.ps1), so the binaries
    carry no path of this machine.

.PARAMETER Target
    Cross-compilation target (defaults to host, e.g. x86_64-pc-windows-msvc).

.PARAMETER Docker
    Builds Linux binaries in the root Dockerfile's builder stage (requires Docker Desktop).

.PARAMETER OutDir
    Output directory (default: dist).

.PARAMETER SkipBuild
    Packages existing binaries without rebuilding.

.PARAMETER NoArchive
    Creates only the directory, without an archive.

.EXAMPLE
    .\scripts\dev\build-release.ps1

.EXAMPLE
    .\scripts\dev\build-release.ps1 -Docker
#>
[CmdletBinding()]
param(
    [string]$Target = '',
    [switch]$Docker,
    [string]$OutDir = 'dist',
    [switch]$SkipBuild,
    [switch]$NoArchive
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
Set-Location -LiteralPath $RepoRoot
. (Join-Path $RepoRoot 'scripts\lib\klog.ps1')
. (Join-Path $RepoRoot 'scripts\lib\remap-paths.ps1')

$Binaries = @('kunlun-gateway', 'kunlun-dispatch', 'kunlun-account', 'kunlun-order', 'kunlun-quote', 'kunlun-reply',
    'kunlun-system', 'kunlun-data', 'kunlun-position', 'kunlun-cli', 'kunlun-secret', 'risk-wal')

# ---------------------------------------------------------------- version
$tomlText = [System.IO.File]::ReadAllText((Join-Path $RepoRoot 'Cargo.toml'), [System.Text.Encoding]::UTF8)
$verMatch = [regex]::Match($tomlText, '(?ms)^\[workspace\.package\][^\[]*?^version\s*=\s*"([^"]+)"')
if (-not $verMatch.Success) {
    Write-KLog 'ERROR' 'release.version' 'msg="cannot read [workspace.package] version from Cargo.toml"'
    exit 1
}
$Version = $verMatch.Groups[1].Value

function Get-HostTriple {
    param([string[]]$Lines)
    foreach ($line in $Lines) {
        if ($line -match '^host:\s*(\S+)') { return $Matches[1] }
    }
    return ''
}

# ---------------------------------------------------------------- build
$StageBin = ''
$tempStage = ''
# THIRD_PARTY_LICENSES.html of the Docker builder stage; empty for a cargo build, which generates it
$stagedLicenses = ''
if ($Docker) {
    $null = Get-Command docker -ErrorAction Stop
    $image = 'kunlun-builder:{0}' -f $Version
    if (-not $SkipBuild) {
        Write-KLog 'INFO' 'release.build' ('mode=docker image={0}' -f $image)
        & docker build --target builder -t $image .
        if ($LASTEXITCODE -ne 0) { Write-KLog 'ERROR' 'release.build' 'msg="docker build failed"'; exit 1 }
    }
    $Target = Get-HostTriple -Lines (& docker run --rm $image rustc -vV)
    $tempStage = Join-Path ([System.IO.Path]::GetTempPath()) ('kunlun-stage-{0}' -f [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force -Path $tempStage | Out-Null
    $cid = (& docker create $image true).Trim()
    & docker cp ('{0}:/out/bin/.' -f $cid) $tempStage
    $cpExit = $LASTEXITCODE
    $stagedLicenses = Join-Path $tempStage 'THIRD_PARTY_LICENSES.html'
    & docker cp ('{0}:/out/licenses/THIRD_PARTY_LICENSES.html' -f $cid) $stagedLicenses
    $licExit = $LASTEXITCODE
    & docker rm $cid | Out-Null
    if ($cpExit -ne 0) { Write-KLog 'ERROR' 'release.build' 'msg="docker cp failed"'; exit 1 }
    if ($licExit -ne 0) {
        Write-KLog 'ERROR' 'release.licenses' 'msg="the builder image has no /out/licenses/THIRD_PARTY_LICENSES.html; rebuild it without -SkipBuild"'
        exit 1
    }
    $StageBin = $tempStage
}
else {
    # cargo-about writes THIRD_PARTY_LICENSES.html once the package is assembled; checked before the build
    & (Join-Path $PSScriptRoot 'third-party-licenses.ps1') -Check
    if ($LASTEXITCODE -ne 0) {
        Write-KLog 'ERROR' 'release.licenses' 'msg="cargo-about is needed for licenses\THIRD_PARTY_LICENSES.html"'
        exit 1
    }
    $hostTriple = Get-HostTriple -Lines (& rustc -vV)
    if ([string]::IsNullOrEmpty($Target)) { $Target = $hostTriple }
    $targetDir = $env:CARGO_TARGET_DIR
    if ([string]::IsNullOrEmpty($targetDir)) { $targetDir = Join-Path $RepoRoot 'target' }
    $cargoArgs = @('build', '--release', '--locked', '--workspace', '--bins', '--exclude', 'kunlun-trading-app', '--exclude', 'kunlun-chan')
    if ($Target -ne $hostTriple) {
        $cargoArgs += @('--target', $Target)
        $StageBin = Join-Path $targetDir (Join-Path $Target 'release')
    }
    else {
        $StageBin = Join-Path $targetDir 'release'
    }
    if (-not $SkipBuild) {
        Write-KLog 'INFO' 'release.build' ('mode=cargo target={0}' -f $Target)
        $savedRustflags = $env:CARGO_ENCODED_RUSTFLAGS
        try {
            $env:CARGO_ENCODED_RUSTFLAGS = Get-KunlunRemapRustflags -RepoRoot $RepoRoot -Target $Target
            & cargo @cargoArgs
            $buildExit = $LASTEXITCODE
        }
        finally {
            $env:CARGO_ENCODED_RUSTFLAGS = $savedRustflags
        }
        if ($buildExit -ne 0) { Write-KLog 'ERROR' 'release.build' ('exit={0}' -f $buildExit); exit 1 }
    }
}

$exeSuffix = ''
if ($Target -like '*windows*') { $exeSuffix = '.exe' }

# ---------------------------------------------------------------- package
$pkgName = 'kunlun-{0}-{1}' -f $Version, $Target
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$outFull = (Resolve-Path -LiteralPath $OutDir).Path
$pkgDir = Join-Path $outFull $pkgName
Write-KLog 'INFO' 'release.pack' ('pkg="{0}"' -f $pkgDir)
if (Test-Path -LiteralPath $pkgDir) { Remove-Item -LiteralPath $pkgDir -Recurse -Force }
New-Item -ItemType Directory -Force -Path (Join-Path $pkgDir 'bin') | Out-Null

foreach ($b in $Binaries) {
    $src = Join-Path $StageBin ($b + $exeSuffix)
    if (-not (Test-Path -LiteralPath $src)) {
        Write-KLog 'ERROR' 'release.pack' ('msg="binary not found" path="{0}"' -f $src)
        exit 1
    }
    Copy-Item -LiteralPath $src -Destination (Join-Path $pkgDir 'bin')
}

# License texts of the crates in the binaries
$pkgLicenses = Join-Path $pkgDir 'licenses'
New-Item -ItemType Directory -Force -Path $pkgLicenses | Out-Null
if ($stagedLicenses) {
    Copy-Item -LiteralPath $stagedLicenses -Destination $pkgLicenses
}
else {
    & (Join-Path $PSScriptRoot 'third-party-licenses.ps1') -OutDir $pkgLicenses
    if ($LASTEXITCODE -ne 0) {
        Write-KLog 'ERROR' 'release.licenses' 'msg="THIRD_PARTY_LICENSES.html could not be generated"'
        exit 1
    }
}
if ($tempStage) { Remove-Item -LiteralPath $tempStage -Recurse -Force }

Copy-Item -LiteralPath (Join-Path $RepoRoot 'configs') -Destination (Join-Path $pkgDir 'configs') -Recurse
Copy-Item -LiteralPath (Join-Path $RepoRoot 'deploy') -Destination (Join-Path $pkgDir 'deploy') -Recurse
$pkgScripts = Join-Path $pkgDir 'scripts'
New-Item -ItemType Directory -Force -Path $pkgScripts | Out-Null
Copy-Item -LiteralPath (Join-Path $RepoRoot 'scripts\utils') -Destination (Join-Path $pkgScripts 'utils') -Recurse
foreach ($name in @('README.md', 'LICENSE', 'NOTICE', 'DISCLAIMER.md', 'DISCLAIMER.zh-CN.md', 'DISCLAIMER.zh-TW.md', '.env.example')) {
    Copy-Item -LiteralPath (Join-Path $RepoRoot $name) -Destination $pkgDir
}

# Normalize scripts, unit files, and configuration files to LF; Latin-1 provides a byte-preserving conversion for UTF-8 content
$latin1 = [System.Text.Encoding]::GetEncoding(28591)
$converted = 0
Get-ChildItem -LiteralPath $pkgDir -Recurse -File -Include '*.sh', '*.service', '*.toml' | ForEach-Object {
    $text = $latin1.GetString([System.IO.File]::ReadAllBytes($_.FullName))
    if ($text.Contains("`r`n")) {
        [System.IO.File]::WriteAllBytes($_.FullName, $latin1.GetBytes($text.Replace("`r`n", "`n")))
        $converted++
    }
}
Write-KLog 'INFO' 'release.pack' ('lf_converted={0}' -f $converted)

# ---------------------------------------------------------------- archive
if (-not $NoArchive) {
    if ($exeSuffix -eq '.exe') {
        $zip = Join-Path $outFull ('{0}.zip' -f $pkgName)
        if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [System.IO.Compression.ZipFile]::CreateFromDirectory($pkgDir, $zip,
            [System.IO.Compression.CompressionLevel]::Optimal, $true)
        Write-KLog 'INFO' 'release.pack' ('archive="{0}"' -f $zip)
    }
    else {
        $tgz = Join-Path $outFull ('{0}.tar.gz' -f $pkgName)
        if (-not (Get-Command tar -ErrorAction SilentlyContinue)) {
            Write-KLog 'ERROR' 'release.pack' 'msg="tar not found; rerun with -NoArchive"'
            exit 1
        }
        & tar -czf $tgz -C $outFull $pkgName
        if ($LASTEXITCODE -ne 0) { Write-KLog 'ERROR' 'release.pack' 'msg="tar failed"'; exit 1 }
        # A tar created on Windows has no executable modes; deploy bin\ with install -m 0755 (see deploy/README.md)
        Write-KLog 'INFO' 'release.pack' ('archive="{0}"' -f $tgz)
    }
}

Write-KLog 'INFO' 'release.done' ('version={0} target={1} dir="{2}"' -f $Version, $Target, $pkgDir)
