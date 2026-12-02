<#
.SYNOPSIS
    Writes THIRD_PARTY_LICENSES.html, the license texts of the Rust crates a workspace is built from, with cargo-about (Windows PowerShell 5.1+).

.DESCRIPTION
    Output: <OutDir>\THIRD_PARTY_LICENSES.html (the directory is created when missing; an earlier file is replaced).

    -Scope workspace (the default) covers the root workspace: the services, the command-line tools, the trading
    App and the SDKs, configured by about.toml in the repository root. -Scope manager-app covers the manager App's
    Tauri shell, a Cargo workspace of its own, configured by apps\kunlun-manager-app\src-tauri\about.toml. Both
    render about.hbs of the repository root and leave dev-dependencies out. The licenses each about.toml accepts
    are the ones its deny.toml allows; a crate under any other license stops the run.

    Steps: cargo metadata --locked (downloads the crates of Cargo.lock this machine does not have yet; nothing
    when it has them all); cargo about generate --locked --offline, so the license texts come from the files the
    crates ship. -Online leaves out --offline: cargo-about may then also fetch license files from the crates'
    repositories and from clearlydefined.io for crates that ship none.

    cargo-about is installed with: cargo install --locked cargo-about

    Exit codes: 0 success (or, with -Check, cargo and cargo-about can run); 1 cargo metadata or cargo-about failed;
    2 invalid options, or cargo or cargo-about not found.

.PARAMETER OutDir
    Directory that receives THIRD_PARTY_LICENSES.html; relative paths resolve against the current directory.

.PARAMETER Scope
    workspace (default) or manager-app.

.PARAMETER Online
    Lets cargo-about read license files from the network where a crate ships none.

.PARAMETER Check
    Only checks that cargo and cargo-about can run; writes nothing and needs no -OutDir.

.EXAMPLE
    .\scripts\dev\third-party-licenses.ps1 -OutDir dist\licenses

.EXAMPLE
    .\scripts\dev\third-party-licenses.ps1 -OutDir dist\licenses-manager -Scope manager-app
#>
[CmdletBinding()]
param(
    [string]$OutDir = '',
    [string]$Scope = 'workspace',
    [switch]$Online,
    [switch]$Check
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
. (Join-Path $RepoRoot 'scripts\lib\klog.ps1')

$OutputName = 'THIRD_PARTY_LICENSES.html'

# ---------------------------------------------------------------- tools
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-KLog 'ERROR' 'licenses.tools' 'msg="cargo not found; install Rust"'
    exit 2
}
# The whole output is read: a pipeline stopped early would end cargo before it sets its exit code
$aboutVersion = ''
$aboutExit = 1
try {
    $aboutOut = @(& cargo about --version 2>$null)
    $aboutExit = $LASTEXITCODE
    if ($aboutOut.Count -gt 0) { $aboutVersion = ([string]$aboutOut[0]).Trim() }
}
catch {
    $aboutVersion = ''
}
if ($aboutExit -ne 0 -or -not $aboutVersion) {
    Write-KLog 'ERROR' 'licenses.tools' 'msg="cargo-about not found; install it with: cargo install --locked cargo-about"'
    exit 2
}
if ($Check) {
    Write-KLog 'INFO' 'licenses.tools' ('cargo_about="{0}"' -f $aboutVersion)
    exit 0
}

# ---------------------------------------------------------------- options
if ([string]::IsNullOrEmpty($OutDir)) {
    Write-KLog 'ERROR' 'licenses.args' 'msg="-OutDir is required"'
    exit 2
}
switch -CaseSensitive ($Scope) {
    'workspace' {
        $manifest = Join-Path $RepoRoot 'Cargo.toml'
        $config = Join-Path $RepoRoot 'about.toml'
        $scopeArgs = @('--workspace')
    }
    'manager-app' {
        $manifest = Join-Path $RepoRoot 'apps\kunlun-manager-app\src-tauri\Cargo.toml'
        $config = Join-Path $RepoRoot 'apps\kunlun-manager-app\src-tauri\about.toml'
        $scopeArgs = @()
    }
    default {
        Write-KLog 'ERROR' 'licenses.args' ('msg="-Scope must be workspace or manager-app" value="{0}"' -f $Scope)
        exit 2
    }
}
$template = Join-Path $RepoRoot 'about.hbs'
$outFull = [System.IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir))
New-Item -ItemType Directory -Force -Path $outFull | Out-Null
$outFile = Join-Path $outFull $OutputName

# ---------------------------------------------------------------- generate
Write-KLog 'INFO' 'licenses.fetch' ('scope={0} manifest="{1}"' -f $Scope, $manifest)
& cargo metadata --locked --format-version 1 --manifest-path $manifest | Out-Null
if ($LASTEXITCODE -ne 0) {
    Write-KLog 'ERROR' 'licenses.fetch' ('msg="cargo metadata failed" exit={0}' -f $LASTEXITCODE)
    exit 1
}
$aboutArgs = @('about', 'generate', '--locked', '--manifest-path', $manifest, '--config', $config) + $scopeArgs
if (-not $Online) { $aboutArgs += '--offline' }
$aboutArgs += @('--output-file', $outFile, $template)
Write-KLog 'INFO' 'licenses.generate' ('scope={0} online={1} cargo_about="{2}"' -f $Scope, [bool]$Online, $aboutVersion)
& cargo @aboutArgs
if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $outFile -PathType Leaf)) {
    Write-KLog 'ERROR' 'licenses.generate' ('msg="cargo about generate failed" exit={0}' -f $LASTEXITCODE)
    exit 1
}
Write-KLog 'INFO' 'licenses.done' ('scope={0} bytes={1} file="{2}"' -f $Scope, (Get-Item -LiteralPath $outFile).Length, $outFile)
exit 0
