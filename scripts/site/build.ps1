<#
.SYNOPSIS
Build the documentation site: sync the repository documents, list the media of a docs checkout, run zola, index the
pages for search, and optionally mirror the result into a docs checkout.

.PARAMETER DocsDir
Checkout of the docs branch (the folder that holds assets/). Without it every figure is a placeholder.

.PARAMETER StrictMedia
Fail when a P0 asset of site/media-catalog.toml is missing from the checkout.

.PARAMETER OutputDir
Where zola writes the site (default: site\public).

.PARAMETER BaseUrl
Build for another address, for example http://127.0.0.1:1111 (default: the one of config.toml).

.PARAMETER NoSearch
Do not run pagefind.

.PARAMETER CopyAssets
Copy the checkout's assets\ into the output, for a complete local preview.

.PARAMETER Deploy
Mirror the output into DocsDir without touching assets, .git, .nojekyll, README.md and CNAME. Nothing is committed.

.NOTES
Tools: python (3.11 or newer), zola (or $env:ZOLA), pagefind_extended or pagefind (or $env:PAGEFIND; the extended
build segments Chinese text).
#>
[CmdletBinding()]
param(
    [string]$DocsDir = '',
    [switch]$StrictMedia,
    [string]$OutputDir = '',
    [string]$BaseUrl = '',
    [switch]$NoSearch,
    [switch]$CopyAssets,
    [switch]$Deploy
)

$ErrorActionPreference = 'Continue'

function Fail([string]$Message) {
    [Console]::Error.WriteLine("error: $Message")
    exit 1
}

function Find-Tool([string[]]$Names) {
    foreach ($n in $Names) {
        $c = Get-Command $n -ErrorAction SilentlyContinue
        if ($c) { return $c.Source }
    }
    return $null
}

$Root = (Resolve-Path (Join-Path (Split-Path -Parent $MyInvocation.MyCommand.Path) '..\..')).Path
if ($OutputDir -eq '') { $OutputDir = Join-Path $Root 'site\public' }
$Python = Find-Tool @('python', 'python3')
if (-not $Python) { Fail 'Python 3.11 or newer is required' }
$Zola = if ($env:ZOLA) { $env:ZOLA } else { Find-Tool @('zola') }
if (-not $Zola) { Fail 'zola is not installed (set ZOLA to its path)' }
if ($Deploy -and $DocsDir -eq '') { Fail '-Deploy needs -DocsDir' }

Write-Host '== sync documents'
& $Python (Join-Path $Root 'scripts\site\sync_docs.py')
if ($LASTEXITCODE -ne 0) { Fail 'sync_docs.py failed' }

Write-Host '== media manifest'
$ManifestArgs = @((Join-Path $Root 'scripts\site\media_manifest.py'))
if ($DocsDir -ne '') { $ManifestArgs += $DocsDir }
if ($StrictMedia) { $ManifestArgs += '--strict-media' }
& $Python @ManifestArgs
if ($LASTEXITCODE -ne 0) { Fail 'media_manifest.py failed' }

Write-Host '== zola build'
$ZolaArgs = @('--root', (Join-Path $Root 'site'), 'build', '--output-dir', $OutputDir, '--force')
if ($BaseUrl -ne '') { $ZolaArgs += @('--base-url', $BaseUrl) }
& $Zola @ZolaArgs
if ($LASTEXITCODE -ne 0) { Fail 'zola build failed' }

if (-not $NoSearch) {
    $Pagefind = if ($env:PAGEFIND) { $env:PAGEFIND } else { Find-Tool @('pagefind_extended', 'pagefind') }
    if ($Pagefind) {
        Write-Host "== search index ($Pagefind)"
        & $Pagefind --site $OutputDir
        if ($LASTEXITCODE -ne 0) { Fail 'pagefind failed' }
    } else {
        Write-Host 'notice: pagefind is not installed; the site has no search index and its search box stays hidden'
    }
}

if ($CopyAssets -and $DocsDir -ne '' -and (Test-Path -LiteralPath (Join-Path $DocsDir 'assets'))) {
    Write-Host '== copy assets for a local preview'
    Copy-Item -Recurse -Force -LiteralPath (Join-Path $DocsDir 'assets') -Destination $OutputDir -ErrorAction Stop
}

if ($Deploy) {
    $Index = Join-Path $OutputDir 'index.html'
    if (-not ((Test-Path -LiteralPath $Index) -and ((Get-Item -LiteralPath $Index).Length -gt 0))) {
        Fail 'the output has no index.html; refusing to deploy an empty site'
    }
    Write-Host "== mirror into $DocsDir"
    & robocopy $OutputDir $DocsDir /MIR /NFL /NDL /NJH /NJS /NP /XD (Join-Path $DocsDir 'assets') (Join-Path $DocsDir '.git') /XF .nojekyll README.md CNAME
    # robocopy reports success with exit codes below 8
    if ($LASTEXITCODE -ge 8) { Fail "robocopy failed with exit status $LASTEXITCODE" }
    $global:LASTEXITCODE = 0
    Write-Host "mirrored; review and commit it in $DocsDir"
}
Write-Host "done: $OutputDir"
