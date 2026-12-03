<#
.SYNOPSIS
    Checks the assets of a draft GitHub release, signs its SHA256SUMS with the update signing key, and builds the
    signed-update version directories from the same executables (Windows PowerShell 5.1+).

.DESCRIPTION
    The draft release v<version> is built by CI; the update signing key stays on this machine. This script is the
    step in between. It never publishes the release: publishing stays a manual
    gh release edit v<version> --draft=false, printed at the end. gh is the only access to GitHub, and nothing is
    written to GitHub without -Upload.

    Steps, in this order; the first failure stops the run (exit code 1):

      1. Refuses unless the release v<version> exists in -Repo and is a draft (gh release view --json
         isDraft,assets,tagName).
      2. gh release download of every asset into -OutDir; the downloaded files must be exactly the assets the
         release lists, with the listed sizes.
      3. gh attestation verify <file> --repo <repo> --source-ref refs/tags/v<version> for every asset except
         *.minisig (-SkipAttestation leaves this out).
      4. SHA256SUMS is checked against the files: it holds one line "<hex>  <name>" per asset except SHA256SUMS
         itself and *.minisig, and every line matches the SHA-256 of the downloaded file. A mismatch, a missing
         file, an extra file or a malformed line fails.
      5. kunlun-secret sign-file --key <key> SHA256SUMS writes SHA256SUMS.minisig into -OutDir (the key's password
         is asked once on the terminal), and kunlun-secret verify-file checks it against
         apps\kunlun-trading-app\update-keys\update.pub. The standard tool verifies it too:
         minisign -Vm SHA256SUMS -p update.pub.
      6. With -Upload: gh release upload v<version> SHA256SUMS.minisig (an older one is replaced). Without it the
         signature stays in -OutDir.
      7. With -UpdateLayout: the version directories of the online update are built from the CI executables, with
         no new compilation:
           - the Windows trading-App zip and the macOS universal tar.gz of the release are extracted below
             <OutDir>\layout-src;
           - pack-client.ps1 -BinDir <Windows executables> -Profile release -UpdateLayout <repo>\dist\updates
             -NoArchive writes dist\updates\windows\<version>\;
           - pack-client.sh --bin-dir <macOS executables> --target universal-apple-darwin --profile release
             --update-layout <repo>\dist\updates --no-archive runs through Git Bash and writes
             dist\updates\macos\<version>\;
           - the license texts of the CI package are reused (--third-party-licenses), the connection profile and the
             CA come from the release settings like publish-update.ps1 -Build, and the notes file of the version is
             used when it exists.
         The checkout must be clean and HEAD must be the commit of the tag v<version>. The layout is unsigned; the
         script then prints the publish-update.ps1 commands that sign, verify and upload it. The packages that
         pack-client would write besides the layout carry the real connection and are not created (-NoArchive); the
         package directories below <OutDir>\layout-pack are for local use only and never go to the release.

    Local release settings (scripts\lib\release-local.ps1): KeyFile is the default of -Key, ReleaseCa (or
    $env:KUNLUN_RELEASE_CA) the CA of -UpdateLayout. Parameters take precedence over the file.

    kunlun-secret runs from a release build: cargo build --release --locked -p kunlun-secret, in
    $env:CARGO_TARGET_DIR when it is set, otherwise in target\ of the repository (-SecretExe names another build).

    Exit codes: 0 success; 1 a step failed; 2 invalid options.

.PARAMETER Version
    Version of the draft release, MAJOR.MINOR.PATCH without leading zeros (for example 0.1.0). Required.

.PARAMETER Repo
    The GitHub repository as owner/name (default: the repository of the git remotes, from gh repo view).

.PARAMETER OutDir
    Where the assets and the signature go (default dist\gh\<version> in the repository).

.PARAMETER Key
    The secret update signing key (default: KeyFile of the release settings, else $env:KUNLUN_UPDATE_SIGNING_KEY).

.PARAMETER SkipAttestation
    Leaves out gh attestation verify.

.PARAMETER Upload
    Uploads SHA256SUMS.minisig to the draft release.

.PARAMETER UpdateLayout
    Builds the signed-update version directories dist\updates\windows\<version> and dist\updates\macos\<version>
    from the release's executables.

.PARAMETER AllowExpiringCa
    With -UpdateLayout: accepts a CA with fewer than 30 days left (passed on to pack-client).

.PARAMETER PasswordStdin
    Reads the key's password as one line from redirected standard input instead of the terminal, for scripted use.

.PARAMETER SecretExe
    A kunlun-secret executable to use instead of the release build.

.PARAMETER Help
    Shows this help (also -h or --help).

.PARAMETER ExtraArgs
    Receives --help; any other unrecognized argument stops the script with exit code 2.

.EXAMPLE
    .\scripts\dev\release-sign.ps1 -Version 0.1.0

.EXAMPLE
    .\scripts\dev\release-sign.ps1 -Version 0.1.0 -Upload -UpdateLayout

.EXAMPLE
    .\scripts\dev\release-sign.ps1 -Version 0.1.0 -Repo <owner>/<name> -SkipAttestation
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string]$Version = '',
    [string]$Repo = '',
    [string]$OutDir = '',
    [string]$Key = '',
    [switch]$SkipAttestation,
    [switch]$Upload,
    [switch]$UpdateLayout,
    [switch]$AllowExpiringCa,
    [switch]$PasswordStdin,
    [string]$SecretExe = '',
    [Alias('h')][switch]$Help,
    [Parameter(ValueFromRemainingArguments = $true, DontShow = $true)][string[]]$ExtraArgs
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
. (Join-Path $RepoRoot 'scripts\lib\klog.ps1')
. (Join-Path $PSScriptRoot 'app-connection.ps1')
. (Join-Path $RepoRoot 'scripts\lib\remap-paths.ps1')

$Ns = 'release-sign'
$ChecksumsName = 'SHA256SUMS'
$SignatureName = 'SHA256SUMS.minisig'
$PubFile = Join-Path $RepoRoot 'apps\kunlun-trading-app\update-keys\update.pub'
$Utf8NoBom = New-Object System.Text.UTF8Encoding -ArgumentList $false

# ---------------------------------------------------------------- helpers
function Exit-Usage {
    param([string]$Message)
    Write-KLog 'ERROR' $Ns ('msg="{0}"' -f $Message)
    exit 2
}

function Exit-Failed {
    param([string]$Message)
    Write-KLog 'ERROR' $Ns ('msg="{0}"' -f $Message)
    exit 1
}

function Resolve-UserPath {
    param([string]$Path)
    return [System.IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path))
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

# Runs gh and returns Code and Lines (standard output and error output together); with -Console the output goes
# to the console instead. gh is the only access to GitHub.
function Invoke-Gh {
    param([string[]]$GhArgs, [switch]$Console)
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        if ($Console) {
            & gh @GhArgs | Out-Host
            return @{ Code = $LASTEXITCODE; Lines = @() }
        }
        $lines = @(& gh @GhArgs 2>&1 | ForEach-Object {
                if ($_ -is [System.Management.Automation.ErrorRecord]) { $_.Exception.Message } else { [string]$_ }
            } | Where-Object { $_ -and $_.Trim() })
        return @{ Code = $LASTEXITCODE; Lines = $lines }
    }
    finally {
        $ErrorActionPreference = $saved
    }
}

# Runs an executable with its output on the console; returns its exit code
function Invoke-Native {
    param([string]$Exe, [string[]]$Arguments, [string]$WorkDir = '')
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    if ($WorkDir) { Push-Location -LiteralPath $WorkDir }
    try {
        & $Exe @Arguments | Out-Host
        return $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $saved
        if ($WorkDir) { Pop-Location }
    }
}

# Runs git in the repository; returns Code and Lines (standard output)
function Invoke-Git {
    param([string[]]$GitArgs)
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $out = @(& git -C $RepoRoot @GitArgs 2>$null | ForEach-Object { [string]$_ })
        return @{ Code = $LASTEXITCODE; Lines = $out }
    }
    finally {
        $ErrorActionPreference = $saved
    }
}

function Get-CargoTargetDir {
    $dir = $env:CARGO_TARGET_DIR
    if ([string]::IsNullOrEmpty($dir)) { return (Join-Path $RepoRoot 'target') }
    if ([System.IO.Path]::IsPathRooted($dir)) { return [System.IO.Path]::GetFullPath($dir) }
    return [System.IO.Path]::GetFullPath((Join-Path $RepoRoot $dir))
}

# kunlun-secret: -SecretExe, else the release build, built on first use
function Get-KunlunSecret {
    if ($SecretExe) {
        $full = Resolve-UserPath $SecretExe
        if (-not (Test-Path -LiteralPath $full -PathType Leaf)) { Exit-Failed ('-SecretExe not found: {0}' -f $full) }
        return $full
    }
    $exe = Join-Path (Get-CargoTargetDir) 'release\kunlun-secret.exe'
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { Exit-Failed 'cargo not found; kunlun-secret is built from the repository (or pass -SecretExe)' }
    Write-KLog 'INFO' $Ns 'msg="building kunlun-secret (release)"'
    # The same flags as the release builds of pack-client.ps1 in the same target directory (scripts\lib\remap-paths.ps1)
    $savedRustflags = $env:CARGO_ENCODED_RUSTFLAGS
    try {
        $env:CARGO_ENCODED_RUSTFLAGS = Get-KunlunRemapRustflags -RepoRoot $RepoRoot
        $code = Invoke-Native -Exe 'cargo' -Arguments @('build', '--release', '--locked', '-p', 'kunlun-secret') -WorkDir $RepoRoot
    }
    finally {
        $env:CARGO_ENCODED_RUSTFLAGS = $savedRustflags
    }
    if ($code -ne 0) { Exit-Failed ('cargo build -p kunlun-secret failed (exit {0})' -f $code) }
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { Exit-Failed ('kunlun-secret not found after the build: {0}' -f $exe) }
    return $exe
}

function Get-FileSha256 {
    param([string]$Path)
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

# Extracts an archive (.zip or .tar.gz) with the Windows tar (bsdtar), which reads both and refuses paths that
# leave the target directory; the tar of Git Bash may come first in PATH and reads no zip
function Expand-Archive2 {
    param([string]$Archive, [string]$Into)
    $tar = Join-Path $env:SystemRoot 'System32\tar.exe'
    if (-not (Test-Path -LiteralPath $tar -PathType Leaf)) { Exit-Failed ('tar.exe not found: {0}' -f $tar) }
    if (Test-Path -LiteralPath $Into) { Remove-Item -LiteralPath $Into -Recurse -Force }
    New-Item -ItemType Directory -Path $Into -Force | Out-Null
    $code = Invoke-Native -Exe $tar -Arguments @('-xf', $Archive, '-C', $Into)
    if ($code -ne 0) { Exit-Failed ('extracting {0} failed (exit {1})' -f $Archive, $code) }
}

# The directory below $Root that holds the file $Name (the package directory of an archive)
function Find-PackageDir {
    param([string]$Root, [string]$Name)
    $hits = @(Get-ChildItem -LiteralPath $Root -Recurse -File -Filter $Name | Where-Object { $_.Name -ceq $Name })
    if ($hits.Count -ne 1) { Exit-Failed ('{0} files named {1} below {2}; expected exactly one package directory' -f $hits.Count, $Name, $Root) }
    return $hits[0].DirectoryName
}

# Git for Windows' bash (not the WSL launcher in System32), found from git.exe
function Get-GitBash {
    $git = Get-Command git -ErrorAction SilentlyContinue
    if (-not $git) { return '' }
    $dir = Split-Path -Parent $git.Source
    for ($i = 0; $i -lt 4 -and $dir; $i++) {
        foreach ($rel in @('bin\bash.exe', 'usr\bin\bash.exe')) {
            $candidate = Join-Path $dir $rel
            if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
        }
        $dir = Split-Path -Parent $dir
    }
    return ''
}

# A path as Git Bash takes it: forward slashes
function ConvertTo-BashPath {
    param([string]$Path)
    return $Path.Replace('\', '/')
}

# ---------------------------------------------------------------- arguments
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
if ($unknown.Count -gt 0) { Exit-Usage ('unknown argument: {0}; see -Help' -f ($unknown -join ' ')) }
if (-not $Version) { Exit-Usage '-Version X.Y.Z is required' }
if (-not (Test-StrictVersion $Version)) { Exit-Usage ('-Version must be MAJOR.MINOR.PATCH without leading zeros, for example 0.1.0; got {0}' -f $Version) }
if ($AllowExpiringCa -and -not $UpdateLayout) { Exit-Usage '-AllowExpiringCa belongs to -UpdateLayout' }
if ($Repo -and $Repo -cnotmatch '^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+\z') { Exit-Usage ('-Repo must be owner/name; got {0}' -f $Repo) }
if ($PasswordStdin -and -not [Console]::IsInputRedirected) {
    Exit-Usage '-PasswordStdin reads the password from redirected standard input; without it the password is asked on the terminal'
}

. (Join-Path $RepoRoot 'scripts\lib\release-local.ps1')
$ReleaseLocal = Get-KunlunReleaseLocal -RepoRoot $RepoRoot

if (-not $Key) { $Key = Get-KunlunReleaseValue $ReleaseLocal 'KeyFile' }
if (-not $Key -and $env:KUNLUN_UPDATE_SIGNING_KEY) { $Key = $env:KUNLUN_UPDATE_SIGNING_KEY }
if (-not $Key) { Exit-Usage 'the update signing key is needed: pass -Key, set KeyFile in scripts\dev\release.local.ps1, or set KUNLUN_UPDATE_SIGNING_KEY' }
$KeyFull = Resolve-UserPath $Key
if (-not (Test-Path -LiteralPath $KeyFull -PathType Leaf)) { Exit-Usage ('signing key not found: {0}' -f $KeyFull) }
if (-not (Test-Path -LiteralPath $PubFile -PathType Leaf)) { Exit-Usage ('public update key not found: {0}' -f $PubFile) }
if (-not (Get-Command gh -ErrorAction SilentlyContinue)) { Exit-Usage 'gh not found; install the GitHub CLI and run gh auth login' }

if (-not $OutDir) { $OutDir = Join-Path $RepoRoot ('dist\gh\' + $Version) }
$OutFull = Resolve-UserPath $OutDir
$Tag = 'v' + $Version

# ---------------------------------------------------------------- repository and release
if (-not $Repo) {
    Push-Location -LiteralPath $RepoRoot
    try { $view = Invoke-Gh -GhArgs @('repo', 'view', '--json', 'nameWithOwner', '--jq', '.nameWithOwner') }
    finally { Pop-Location }
    if ($view.Code -ne 0 -or $view.Lines.Count -eq 0 -or $view.Lines[0].Trim() -cnotmatch '^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+\z') {
        Exit-Failed ('cannot tell the GitHub repository from the git remotes (gh repo view: {0}); pass -Repo owner/name' -f ($view.Lines -join ' '))
    }
    $Repo = $view.Lines[0].Trim()
}
Write-KLog 'INFO' $Ns ('version={0} repo={1} out="{2}" upload={3} update_layout={4}' -f $Version, $Repo, $OutFull, $Upload.IsPresent, $UpdateLayout.IsPresent)

$rel = Invoke-Gh -GhArgs @('release', 'view', $Tag, '--repo', $Repo, '--json', 'isDraft,assets,tagName')
if ($rel.Code -ne 0) {
    Exit-Failed ('release {0} was not found in {1}, or gh cannot read it (gh auth status): {2}' -f $Tag, $Repo, ($rel.Lines -join ' '))
}
try { $release = ($rel.Lines -join "`n") | ConvertFrom-Json }
catch { Exit-Failed ('gh release view did not answer JSON: {0}' -f ($rel.Lines -join ' ')) }
if (-not $release.isDraft) {
    Exit-Failed ('release {0} of {1} is already published; only a draft is signed here (a published release is immutable)' -f $Tag, $Repo)
}
$assets = @($release.assets)
if ($assets.Count -eq 0) { Exit-Failed ('the draft {0} has no assets' -f $Tag) }
$assetNames = @($assets | ForEach-Object { [string]$_.name })
if ($assetNames -cnotcontains $ChecksumsName) { Exit-Failed ('the draft {0} has no {1}' -f $Tag, $ChecksumsName) }
foreach ($n in $assetNames) {
    if ($n -cnotmatch '^[A-Za-z0-9][A-Za-z0-9._+-]*\z') { Exit-Failed ('asset name {0} has characters other than A-Z a-z 0-9 . _ + -' -f $n) }
}
Write-KLog 'INFO' $Ns ('draft={0} assets={1}' -f $Tag, $assetNames.Count)

# ---------------------------------------------------------------- download
New-Item -ItemType Directory -Path $OutFull -Force | Out-Null
$dl = Invoke-Gh -GhArgs @('release', 'download', $Tag, '--repo', $Repo, '--dir', $OutFull, '--clobber') -Console
if ($dl.Code -ne 0) { Exit-Failed ('gh release download failed (exit {0})' -f $dl.Code) }
$present = @(Get-ChildItem -LiteralPath $OutFull -File | ForEach-Object { $_.Name })
$missing = @($assetNames | Where-Object { $present -cnotcontains $_ })
# Files of an earlier run of this script are not assets
$extra = @($present | Where-Object { $assetNames -cnotcontains $_ -and $_ -cne $SignatureName })
if ($missing.Count -gt 0) { Exit-Failed ('assets not downloaded: {0}' -f ($missing -join ', ')) }
if ($extra.Count -gt 0) { Exit-Failed ('{0} holds files that are not assets of the release: {1}; use an empty -OutDir' -f $OutFull, ($extra -join ', ')) }
foreach ($a in $assets) {
    $size = (Get-Item -LiteralPath (Join-Path $OutFull ([string]$a.name))).Length
    if ([long]$a.size -ne $size) { Exit-Failed ('{0} is {1} bytes, the release lists {2}' -f $a.name, $size, $a.size) }
}
Write-KLog 'INFO' $Ns 'msg="assets downloaded"'

# ---------------------------------------------------------------- attestations
$attested = @($assetNames | Where-Object { $_ -cnotlike '*.minisig' })
if ($SkipAttestation) {
    Write-KLog 'WARN' $Ns 'msg="attestations not verified (-SkipAttestation)"'
}
else {
    foreach ($n in $attested) {
        $v = Invoke-Gh -GhArgs @('attestation', 'verify', (Join-Path $OutFull $n), '--repo', $Repo, '--source-ref', ('refs/tags/' + $Tag)) -Console
        if ($v.Code -ne 0) { Exit-Failed ('gh attestation verify failed for {0} (exit {1}); the file was not built by the release workflow of {2} at {3}' -f $n, $v.Code, $Repo, $Tag) }
        Write-KLog 'INFO' $Ns ('attestation=ok file={0}' -f $n)
    }
}

# ---------------------------------------------------------------- SHA256SUMS against the files
$sumsPath = Join-Path $OutFull $ChecksumsName
$listed = [ordered]@{}
$lineNo = 0
foreach ($line in [System.IO.File]::ReadAllText($sumsPath, $Utf8NoBom).Split("`n")) {
    $lineNo++
    $text = $line.TrimEnd("`r")
    if ($text -eq '') { continue }
    if ($text -cnotmatch '^([0-9a-f]{64})  ([A-Za-z0-9][A-Za-z0-9._+-]*)\z') {
        Exit-Failed ('{0} line {1} is not "<sha256>  <name>"' -f $ChecksumsName, $lineNo)
    }
    if ($listed.Contains($Matches[2])) { Exit-Failed ('{0} lists {1} twice' -f $ChecksumsName, $Matches[2]) }
    $listed[$Matches[2]] = $Matches[1]
}
$covered = @($assetNames | Where-Object { $_ -cne $ChecksumsName -and $_ -cnotlike '*.minisig' })
$notListed = @($covered | Where-Object { -not $listed.Contains($_) })
$unknownListed = @($listed.Keys | Where-Object { $covered -cnotcontains $_ })
if ($notListed.Count -gt 0) { Exit-Failed ('{0} does not list: {1}' -f $ChecksumsName, ($notListed -join ', ')) }
if ($unknownListed.Count -gt 0) { Exit-Failed ('{0} lists files that are not assets: {1}' -f $ChecksumsName, ($unknownListed -join ', ')) }
foreach ($n in $covered) {
    $actual = Get-FileSha256 (Join-Path $OutFull $n)
    if ($actual -cne $listed[$n]) { Exit-Failed ('{0}: SHA-256 is {1}, {2} says {3}' -f $n, $actual, $ChecksumsName, $listed[$n]) }
}
Write-KLog 'INFO' $Ns ('sha256sums=ok files={0}' -f $covered.Count)

# ---------------------------------------------------------------- sign and verify SHA256SUMS
$secret = Get-KunlunSecret
$signArgs = @('sign-file', '--key', $KeyFull)
if ($PasswordStdin) { $signArgs += '--password-stdin' }
$signArgs += $sumsPath
$code = Invoke-Native -Exe $secret -Arguments $signArgs
if ($code -ne 0) { Exit-Failed ('kunlun-secret sign-file failed (exit {0})' -f $code) }
$sigPath = Join-Path $OutFull $SignatureName
$code = Invoke-Native -Exe $secret -Arguments @('verify-file', '--pubkey', $PubFile, $sumsPath)
if ($code -ne 0) { Exit-Failed ('{0} does not verify against {1}: the signing key is not the key the App trusts' -f $SignatureName, $PubFile) }
Write-KLog 'INFO' $Ns ('signed file="{0}"' -f $sigPath)

if ($Upload) {
    $up = Invoke-Gh -GhArgs @('release', 'upload', $Tag, $sigPath, '--repo', $Repo, '--clobber') -Console
    if ($up.Code -ne 0) { Exit-Failed ('gh release upload failed (exit {0})' -f $up.Code) }
    Write-KLog 'INFO' $Ns ('uploaded={0} release={1}' -f $SignatureName, $Tag)
}
else {
    Write-KLog 'INFO' $Ns ('msg="{0} stays in the output directory; run again with -Upload to attach it to the draft"' -f $SignatureName)
}

# ---------------------------------------------------------------- signed-update version directories
if ($UpdateLayout) {
    $winArchive = Join-Path $OutFull ('kunlun-trading-app-{0}-x86_64-pc-windows-msvc.zip' -f $Version)
    $macArchive = Join-Path $OutFull ('kunlun-trading-app-{0}-universal-apple-darwin.tar.gz' -f $Version)
    foreach ($f in @($winArchive, $macArchive)) {
        if (-not (Test-Path -LiteralPath $f -PathType Leaf)) { Exit-Failed ('-UpdateLayout needs {0} in the release' -f (Split-Path -Leaf $f)) }
    }
    $tagCommit = Invoke-Git @('rev-parse', '--verify', '-q', ('refs/tags/{0}^{{commit}}' -f $Tag))
    $head = Invoke-Git @('rev-parse', 'HEAD')
    if ($tagCommit.Code -ne 0 -or $tagCommit.Lines.Count -eq 0) { Exit-Failed ('tag {0} does not exist in this checkout; git fetch --tags' -f $Tag) }
    if ($head.Code -ne 0 -or $head.Lines[0].Trim() -cne $tagCommit.Lines[0].Trim()) { Exit-Failed ('HEAD is not the commit of {0}; git checkout {0}' -f $Tag) }
    $status = Invoke-Git @('status', '--porcelain')
    if ($status.Code -ne 0 -or $status.Lines.Count -gt 0) { Exit-Failed 'the working tree is not clean (git status --porcelain); the update manifests record the checkout' }
    $bash = Get-GitBash
    if (-not $bash) { Exit-Failed 'Git Bash not found next to git.exe; pack-client.sh for the macOS directory runs through it' }

    $caSource = Resolve-AppConnectionCaSource -RepoRoot $RepoRoot -ProfileName 'release' -Ca ''
    $caFull = $caSource.Path
    $notesFile = Join-Path $RepoRoot ('apps\kunlun-trading-app\package\release-notes\{0}.json' -f $Version)
    if (-not (Test-Path -LiteralPath $notesFile -PathType Leaf)) {
        $notesFile = ''
        Write-KLog 'WARN' $Ns ('msg="no release notes: apps\kunlun-trading-app\package\release-notes\{0}.json does not exist; the update is offered without notes"' -f $Version)
    }

    $srcRoot = Join-Path $OutFull 'layout-src'
    $winSrc = Join-Path $srcRoot 'windows'
    $macSrc = Join-Path $srcRoot 'macos'
    Expand-Archive2 -Archive $winArchive -Into $winSrc
    Expand-Archive2 -Archive $macArchive -Into $macSrc
    $winBin = Find-PackageDir -Root $winSrc -Name 'kunlun-trading-app.exe'
    $macBin = Find-PackageDir -Root $macSrc -Name 'kunlun-trading-app'
    foreach ($f in @((Join-Path $winBin 'kunlun-cli.exe'), (Join-Path $macBin 'kunlun-cli'),
            (Join-Path $winBin 'licenses\THIRD_PARTY_LICENSES.html'), (Join-Path $macBin 'licenses/THIRD_PARTY_LICENSES.html'))) {
        if (-not (Test-Path -LiteralPath $f -PathType Leaf)) { Exit-Failed ('the release package lacks {0}' -f $f) }
    }

    $layoutFull = Join-Path $RepoRoot 'dist\updates'
    $packOut = Join-Path $OutFull 'layout-pack'
    $psExe = (Get-Process -Id $PID).Path

    Write-KLog 'INFO' $Ns 'msg="Windows version directory"'
    $packArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $PSScriptRoot 'pack-client.ps1'),
        '-BinDir', $winBin, '-ThirdPartyLicenses', (Join-Path $winBin 'licenses\THIRD_PARTY_LICENSES.html'),
        '-Profile', 'release', '-Ca', $caFull, '-UpdateLayout', $layoutFull, '-OutDir', $packOut, '-NoArchive')
    if ($AllowExpiringCa) { $packArgs += '-AllowExpiringCa' }
    if ($notesFile) { $packArgs += @('-NotesFile', $notesFile) }
    $code = Invoke-Native -Exe $psExe -Arguments $packArgs
    if ($code -ne 0) { Exit-Failed ('pack-client.ps1 -BinDir failed (exit {0}); its log above says why' -f $code) }

    # A macOS executable cannot run on this machine: pack-client.sh looks for the update public keys in its bytes
    # instead of running it, and pack-client.sh checks the tag and the clean tree itself.
    Write-KLog 'INFO' $Ns 'msg="macOS version directory"'
    $shArgs = @('scripts/dev/pack-client.sh', '--bin-dir', (ConvertTo-BashPath $macBin),
        '--third-party-licenses', (ConvertTo-BashPath (Join-Path $macBin 'licenses/THIRD_PARTY_LICENSES.html')),
        '--target', 'universal-apple-darwin', '--profile', 'release', '--ca', (ConvertTo-BashPath $caFull),
        '--update-layout', (ConvertTo-BashPath $layoutFull), '--out-dir', (ConvertTo-BashPath $packOut),
        '--no-archive')
    if ($AllowExpiringCa) { $shArgs += '--allow-expiring-ca' }
    if ($notesFile) { $shArgs += @('--notes-file', (ConvertTo-BashPath $notesFile)) }
    $code = Invoke-Native -Exe $bash -Arguments $shArgs -WorkDir $RepoRoot
    if ($code -ne 0) { Exit-Failed ('pack-client.sh --bin-dir failed (exit {0}); its log above says why' -f $code) }

    foreach ($p in @('windows', 'macos')) {
        $manifest = Join-Path $layoutFull ('{0}\{1}\update-manifest.json' -f $p, $Version)
        if (-not (Test-Path -LiteralPath $manifest -PathType Leaf)) { Exit-Failed ('{0} was not written' -f $manifest) }
        Write-KLog 'INFO' $Ns ('version_dir="{0}" signed=no' -f (Split-Path -Parent $manifest))
    }
}

# ---------------------------------------------------------------- next steps
Write-Host ''
Write-Host 'Next steps (printed, not run):'
if ($UpdateLayout) {
    Write-Host ('  .\scripts\dev\publish-update.ps1 -Version {0} -Build -Step sign,verify' -f $Version)
    Write-Host ('  .\scripts\dev\publish-update.ps1 -Version {0} -Upload -Target <target>   # local, or a target of scripts\dev\release.local.ps1' -f $Version)
}
if (-not $Upload) {
    Write-Host ('  .\scripts\dev\release-sign.ps1 -Version {0} -Upload   # attach {1} to the draft' -f $Version, $SignatureName)
}
Write-Host ('  gh release edit {0} --repo {1} --draft=false   # publishes the release; check the assets and the notes first' -f $Tag, $Repo)
exit 0
