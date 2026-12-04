<#
.SYNOPSIS
    Checks the assets of a draft GitHub release, signs its SHA256SUMS with the update signing key, and builds the
    signed-update version directories from the same executables (Windows PowerShell 5.1+).

.DESCRIPTION
    The draft release v<version> is built by CI; the update signing key stays on this machine. This script is the
    step in between. It never publishes the release: publishing stays a manual
    gh release edit v<version> --draft=false, printed at the end. gh is the only access to GitHub, and nothing is
    written to GitHub without -Upload.

    Every step is resumable: a rerun does only the work that is still open (see "Resuming"). The first failure
    stops the run (exit code 1).

    Checks before any download or signing (exit code 2 for options and settings, 1 for the rest):
      - gh is installed and authenticated, and the repository is known (-Repo, else gh repo view);
      - the release v<version> exists and is a draft (not with -LayoutOnly, which does not call GitHub);
      - the update signing key file exists when signing is still needed, and
        apps\kunlun-trading-app\update-keys\update.pub exists;
      - kunlun-secret is available (built first when it must be);
      - with -UpdateLayout and -LayoutOnly: Git Bash is found, the tag v<version> exists in this checkout
        (git fetch --tags), the release connection profile (configs\app-connection\release.env) is valid and the
        release CA resolves and passes the checks of pack-client.

    Steps, in this order:

      1. gh release view --json isDraft,assets,tagName; the release must be a draft.
      2. SHA256SUMS is downloaded and read: it holds one line "<hex>  <name>" per asset except SHA256SUMS itself
         and *.minisig. The assets of the draft must be exactly those files, SHA256SUMS and an optional
         SHA256SUMS.minisig; a malformed or duplicate line, a missing or an extra asset fails.
      3. Every listed asset is kept in -OutDir when the SHA-256 of the local file equals its line, and downloaded
         (gh release download -p <name> --clobber) otherwise. Each downloaded file must then match its line and
         the size the release lists.
      4. gh attestation verify <file> --repo <repo> --source-ref refs/tags/v<version> for every asset except
         *.minisig (-SkipAttestation leaves this out). A verified file is recorded in <OutDir>\attested.txt as
         "<sha256>  <name>" and is not verified again while its hash is the recorded one.
      5. kunlun-secret sign-file --key <key> SHA256SUMS writes SHA256SUMS.minisig into -OutDir (the key's password
         is asked once on the terminal), and kunlun-secret verify-file checks it against update.pub. The standard
         tool verifies it too: minisign -Vm SHA256SUMS -p update.pub. An existing SHA256SUMS.minisig in -OutDir
         that verifies for the current SHA256SUMS is kept and nothing is signed.
      6. With -Upload: gh release upload v<version> SHA256SUMS.minisig --clobber, unless the draft already holds a
         SHA256SUMS.minisig with the same bytes. Without -Upload the signature stays in -OutDir.
      7. With -UpdateLayout: the version directories of the online update, see below.

    Resuming: a rerun with the same -OutDir downloads only the assets that are missing or differ from SHA256SUMS,
    verifies only the attestations that are not in attested.txt, signs only when there is no valid signature, and
    uploads only a signature the draft does not hold. -Fresh ignores all of it: every asset is downloaded again,
    every attestation verified again and SHA256SUMS signed again.

    Update directories (-UpdateLayout, or -LayoutOnly): built from the CI executables, with no compilation.
      - The Windows trading-App zip and the macOS universal tar.gz are extracted below <OutDir>\layout-src.
      - A temporary git worktree at the tag v<version> (git worktree add --detach, in the temporary directory) is
        the checkout the manifests record, so uncommitted work in this checkout does not matter. Its
        scripts\dev\pack-client.ps1 runs with -BinDir <Windows executables> -Profile release -NoArchive and its
        pack-client.sh through Git Bash with --bin-dir <macOS executables> --target universal-apple-darwin
        --profile release --no-archive, both with --update-layout <this checkout>\dist\updates and the package
        directories in <OutDir>\layout-pack (for local use only; they never go to the release). The release
        connection file of this checkout is copied into that worktree, where git ignores it. The license texts of the
        CI package are reused, the CA comes from the release settings like publish-update.ps1 -Build, and the
        notes file of the tag is used when it exists. The worktree is always removed afterwards.
      - A platform whose dist\updates\<platform>\<version>\update-manifest.json exists is skipped (delete the
        directory to build it again); a directory that has update-manifest.json.minisig is never touched.
      - The directories are unsigned; the script prints the publish-update.ps1 commands that sign, verify and
        upload them.

    -LayoutOnly builds only the update directories from the files in -OutDir and makes no call to GitHub, so it
    also serves a release that is already published. SHA256SUMS in -OutDir must exist; the files in -OutDir are
    checked against it, and the Windows and macOS trading-App archives must be recorded in attested.txt (unless
    -SkipAttestation). It cannot be combined with -Upload.

    Local release settings (scripts\lib\release-local.ps1): KeyFile is the default of -Key, ReleaseCa (or
    $env:KUNLUN_RELEASE_CA) the CA of the update directories. Parameters take precedence over the file.

    kunlun-secret runs from a release build: cargo build --release --locked -p kunlun-secret, in
    $env:CARGO_TARGET_DIR when it is set, otherwise in target\ of the repository; an existing build is used as it
    is (-SecretExe names another one).

    Exit codes: 0 success; 1 a step failed; 2 invalid options or settings.

.PARAMETER Version
    Version of the draft release, MAJOR.MINOR.PATCH without leading zeros (for example 0.1.0). Required.

.PARAMETER Repo
    The GitHub repository as owner/name (default: the repository of the git remotes, from gh repo view).

.PARAMETER OutDir
    Where the assets, attested.txt and the signature go (default dist\gh\<version> in the repository).

.PARAMETER Key
    The secret update signing key (default: KeyFile of the release settings, else $env:KUNLUN_UPDATE_SIGNING_KEY).

.PARAMETER SkipAttestation
    Leaves out gh attestation verify (and the attested.txt requirement of -LayoutOnly).

.PARAMETER Upload
    Uploads SHA256SUMS.minisig to the draft release.

.PARAMETER UpdateLayout
    Builds the signed-update version directories dist\updates\windows\<version> and dist\updates\macos\<version>
    from the release's executables.

.PARAMETER LayoutOnly
    Builds only the update directories, from the files already in -OutDir; no GitHub calls. Implies -UpdateLayout.

.PARAMETER Fresh
    Ignores the local results: downloads, verifies and signs everything again.

.PARAMETER AllowExpiringCa
    With -UpdateLayout or -LayoutOnly: accepts a CA with fewer than 30 days left (passed on to pack-client).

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
    .\scripts\dev\release-sign.ps1 -Version 0.1.0 -LayoutOnly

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
    [switch]$LayoutOnly,
    [switch]$Fresh,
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
$AttestedName = 'attested.txt'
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

# Runs git in the repository; returns Code and Lines (standard output; with -WithError the error output too)
function Invoke-Git {
    param([string[]]$GitArgs, [switch]$WithError)
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        if ($WithError) {
            $out = @(& git -C $RepoRoot @GitArgs 2>&1 | ForEach-Object {
                    if ($_ -is [System.Management.Automation.ErrorRecord]) { $_.Exception.Message } else { [string]$_ }
                })
        }
        else {
            $out = @(& git -C $RepoRoot @GitArgs 2>$null | ForEach-Object { [string]$_ })
        }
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

# kunlun-secret: -SecretExe, else the release build, built when it does not exist yet
function Get-KunlunSecret {
    if ($SecretExe) {
        $full = Resolve-UserPath $SecretExe
        if (-not (Test-Path -LiteralPath $full -PathType Leaf)) { Exit-Failed ('-SecretExe not found: {0}' -f $full) }
        return $full
    }
    $exe = Join-Path (Get-CargoTargetDir) 'release\kunlun-secret.exe'
    if (Test-Path -LiteralPath $exe -PathType Leaf) { return $exe }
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

# True when both files exist and have the same bytes
function Test-SameFile {
    param([string]$A, [string]$B)
    if (-not (Test-Path -LiteralPath $A -PathType Leaf) -or -not (Test-Path -LiteralPath $B -PathType Leaf)) { return $false }
    if ((Get-Item -LiteralPath $A).Length -ne (Get-Item -LiteralPath $B).Length) { return $false }
    return ((Get-FileSha256 $A) -ceq (Get-FileSha256 $B))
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

# Reads a SHA256SUMS file: name -> hex, in file order. Any malformed or duplicate line fails.
function Read-Sums {
    param([string]$Path)
    $listed = [ordered]@{}
    $lineNo = 0
    foreach ($line in [System.IO.File]::ReadAllText($Path, $Utf8NoBom).Split("`n")) {
        $lineNo++
        $text = $line.TrimEnd("`r")
        if ($text -eq '') { continue }
        if ($text -cnotmatch '^([0-9a-f]{64})  ([A-Za-z0-9][A-Za-z0-9._+-]*)\z') {
            Exit-Failed ('{0} line {1} is not "<sha256>  <name>"' -f $ChecksumsName, $lineNo)
        }
        if ($listed.Contains($Matches[2])) { Exit-Failed ('{0} lists {1} twice' -f $ChecksumsName, $Matches[2]) }
        $listed[$Matches[2]] = $Matches[1]
    }
    return $listed
}

# The recorded attestations of the output directory: a set of "<sha256>  <name>" lines
function Read-Attested {
    param([string]$Path)
    $set = New-Object 'System.Collections.Generic.HashSet[string]' -ArgumentList ([System.StringComparer]::Ordinal)
    if (Test-Path -LiteralPath $Path -PathType Leaf) {
        foreach ($line in [System.IO.File]::ReadAllText($Path, $Utf8NoBom).Split("`n")) {
            $text = $line.TrimEnd("`r")
            if ($text -cmatch '^[0-9a-f]{64}  [A-Za-z0-9][A-Za-z0-9._+-]*\z') { [void]$set.Add($text) }
        }
    }
    return , $set
}

# Removes the temporary worktree of the update directories and prunes the worktree list
function Remove-TempWorktree {
    param([string]$Path)
    $r = Invoke-Git @('worktree', 'remove', '--force', $Path) -WithError
    if ($r.Code -ne 0 -and (Test-Path -LiteralPath $Path)) {
        Remove-Item -LiteralPath $Path -Recurse -Force -ErrorAction SilentlyContinue
    }
    [void](Invoke-Git @('worktree', 'prune') -WithError)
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
if ($LayoutOnly) {
    if ($Upload) { Exit-Usage '-LayoutOnly makes no GitHub call and cannot be combined with -Upload' }
    $UpdateLayout = [switch]$true
}
if ($AllowExpiringCa -and -not $UpdateLayout) { Exit-Usage '-AllowExpiringCa belongs to -UpdateLayout and -LayoutOnly' }
if ($Repo -and $Repo -cnotmatch '^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+\z') { Exit-Usage ('-Repo must be owner/name; got {0}' -f $Repo) }
if ($PasswordStdin -and -not $LayoutOnly -and -not [Console]::IsInputRedirected) {
    Exit-Usage '-PasswordStdin reads the password from redirected standard input; without it the password is asked on the terminal'
}

. (Join-Path $RepoRoot 'scripts\lib\release-local.ps1')
$ReleaseLocal = Get-KunlunReleaseLocal -RepoRoot $RepoRoot

if (-not $OutDir) { $OutDir = Join-Path $RepoRoot ('dist\gh\' + $Version) }
$OutFull = Resolve-UserPath $OutDir
$Tag = 'v' + $Version
$sumsPath = Join-Path $OutFull $ChecksumsName
$sigPath = Join-Path $OutFull $SignatureName
$attestedPath = Join-Path $OutFull $AttestedName
$winArchiveName = 'kunlun-trading-app-{0}-x86_64-pc-windows-msvc.zip' -f $Version
$macArchiveName = 'kunlun-trading-app-{0}-universal-apple-darwin.tar.gz' -f $Version
$winArchive = Join-Path $OutFull $winArchiveName
$macArchive = Join-Path $OutFull $macArchiveName
$layoutFull = Join-Path $RepoRoot 'dist\updates'

# ---------------------------------------------------------------- preconditions
# Everything that can be known without downloading, before the first download or signature
if (-not (Test-Path -LiteralPath $PubFile -PathType Leaf)) { Exit-Usage ('public update key not found: {0}' -f $PubFile) }

$KeyFull = ''
if (-not $Key) { $Key = Get-KunlunReleaseValue $ReleaseLocal 'KeyFile' }
if (-not $Key -and $env:KUNLUN_UPDATE_SIGNING_KEY) { $Key = $env:KUNLUN_UPDATE_SIGNING_KEY }
if ($Key) { $KeyFull = Resolve-UserPath $Key }

if (-not $LayoutOnly) {
    if (-not (Get-Command gh -ErrorAction SilentlyContinue)) { Exit-Usage 'gh not found; install the GitHub CLI and run gh auth login' }
    $auth = Invoke-Gh -GhArgs @('auth', 'status')
    if ($auth.Code -ne 0) { Exit-Failed ('gh is not authenticated; run gh auth login ({0})' -f ($auth.Lines -join ' ')) }
    if (-not $Repo) {
        Push-Location -LiteralPath $RepoRoot
        try { $view = Invoke-Gh -GhArgs @('repo', 'view', '--json', 'nameWithOwner', '--jq', '.nameWithOwner') }
        finally { Pop-Location }
        if ($view.Code -ne 0 -or $view.Lines.Count -eq 0 -or $view.Lines[0].Trim() -cnotmatch '^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+\z') {
            Exit-Failed ('cannot tell the GitHub repository from the git remotes (gh repo view: {0}); pass -Repo owner/name' -f ($view.Lines -join ' '))
        }
        $Repo = $view.Lines[0].Trim()
    }
}
Write-KLog 'INFO' $Ns ('version={0} repo={1} out="{2}" upload={3} update_layout={4} layout_only={5} fresh={6}' -f $Version, $(if ($Repo) { $Repo } else { '-' }), $OutFull, $Upload.IsPresent, $UpdateLayout.IsPresent, $LayoutOnly.IsPresent, $Fresh.IsPresent)

if (-not $LayoutOnly) {
    $rel = Invoke-Gh -GhArgs @('release', 'view', $Tag, '--repo', $Repo, '--json', 'isDraft,assets,tagName')
    if ($rel.Code -ne 0) {
        Exit-Failed ('release {0} was not found in {1}, or gh cannot read it (gh auth status): {2}' -f $Tag, $Repo, ($rel.Lines -join ' '))
    }
    try { $release = ($rel.Lines -join "`n") | ConvertFrom-Json }
    catch { Exit-Failed ('gh release view did not answer JSON: {0}' -f ($rel.Lines -join ' ')) }
    if (-not $release.isDraft) {
        Exit-Failed ('release {0} of {1} is already published; only a draft is signed here (a published release is immutable); -LayoutOnly builds the update directories of a published release' -f $Tag, $Repo)
    }
    $assets = @($release.assets)
    if ($assets.Count -eq 0) { Exit-Failed ('the draft {0} has no assets' -f $Tag) }
    $assetNames = @($assets | ForEach-Object { [string]$_.name })
    if ($assetNames -cnotcontains $ChecksumsName) { Exit-Failed ('the draft {0} has no {1}' -f $Tag, $ChecksumsName) }
    foreach ($n in $assetNames) {
        if ($n -cnotmatch '^[A-Za-z0-9][A-Za-z0-9._+-]*\z') { Exit-Failed ('asset name {0} has characters other than A-Z a-z 0-9 . _ + -' -f $n) }
    }
    if ($UpdateLayout) {
        foreach ($n in @($winArchiveName, $macArchiveName)) {
            if ($assetNames -cnotcontains $n) { Exit-Failed ('-UpdateLayout needs {0} in the release' -f $n) }
        }
    }
    Write-KLog 'INFO' $Ns ('draft={0} assets={1}' -f $Tag, $assetNames.Count)
    $secret = Get-KunlunSecret
    # Without a signature of an earlier run, signing is certain: its key is needed before anything is downloaded
    if ($Fresh -or -not (Test-Path -LiteralPath $sigPath -PathType Leaf)) {
        if (-not $KeyFull) { Exit-Usage 'the update signing key is needed: pass -Key, set KeyFile in scripts\dev\release.local.ps1, or set KUNLUN_UPDATE_SIGNING_KEY' }
        if (-not (Test-Path -LiteralPath $KeyFull -PathType Leaf)) { Exit-Usage ('signing key not found: {0}' -f $KeyFull) }
    }
}
else {
    if (-not (Test-Path -LiteralPath $sumsPath -PathType Leaf)) { Exit-Failed ('-LayoutOnly needs {0} in {1}' -f $ChecksumsName, $OutFull) }
    foreach ($f in @($winArchive, $macArchive)) {
        if (-not (Test-Path -LiteralPath $f -PathType Leaf)) { Exit-Failed ('-LayoutOnly needs {0} in {1}' -f (Split-Path -Leaf $f), $OutFull) }
    }
}

if ($UpdateLayout) {
    $tagCommit = Invoke-Git @('rev-parse', '--verify', '-q', ('refs/tags/{0}^{{commit}}' -f $Tag))
    if ($tagCommit.Code -ne 0 -or $tagCommit.Lines.Count -eq 0) { Exit-Failed ('tag {0} does not exist in this checkout; git fetch --tags' -f $Tag) }
    $bash = Get-GitBash
    if (-not $bash) { Exit-Failed 'Git Bash not found next to git.exe; pack-client.sh for the macOS directory runs through it' }
    $connFile = Get-AppConnectionProfilePath -RepoRoot $RepoRoot -ProfileName 'release'
    $conn = Test-AppConnectionFile -Path $connFile -RequireCertsCa
    if (-not $conn.Ok) { Exit-Usage ('the release connection profile is not usable: {0} ({1})' -f $conn.Problem, $connFile) }
    $caSource = Resolve-AppConnectionCaSource -RepoRoot $RepoRoot -ProfileName 'release' -Ca ''
    $caFull = $caSource.Path
    $caCheck = Test-AppConnectionCa -Path $caFull -ProfileName 'release' -AllowExpiringCa:$AllowExpiringCa
    if (-not $caCheck.Ok) {
        Exit-Usage ('the release CA is not usable: {0} (path "{1}", source {2}); set ReleaseCa in scripts\dev\release.local.ps1 or $env:KUNLUN_RELEASE_CA' -f $caCheck.Problem, $caFull, $caSource.Origin)
    }
}

# ---------------------------------------------------------------- SHA256SUMS, download, attestations, signature
$attestedSet = New-Object 'System.Collections.Generic.HashSet[string]' -ArgumentList ([System.StringComparer]::Ordinal)
if (-not $Fresh -or $LayoutOnly) { $attestedSet = Read-Attested $attestedPath }

function Test-Attested {
    param([string]$Name, [string]$Hash)
    return $attestedSet.Contains(('{0}  {1}' -f $Hash, $Name))
}

function Add-Attested {
    param([string]$Name, [string]$Hash)
    $line = '{0}  {1}' -f $Hash, $Name
    if ($attestedSet.Add($line)) {
        [System.IO.File]::AppendAllText($attestedPath, $line + "`n", $Utf8NoBom)
    }
}

if (-not $LayoutOnly) {
    New-Item -ItemType Directory -Path $OutFull -Force | Out-Null
    if ($Fresh -and (Test-Path -LiteralPath $attestedPath)) { Remove-Item -LiteralPath $attestedPath -Force }

    # SHA256SUMS decides what the draft must hold; it is always fetched again
    $dl = Invoke-Gh -GhArgs @('release', 'download', $Tag, '--repo', $Repo, '--dir', $OutFull, '-p', $ChecksumsName, '--clobber') -Console
    if ($dl.Code -ne 0 -or -not (Test-Path -LiteralPath $sumsPath -PathType Leaf)) { Exit-Failed ('gh release download of {0} failed (exit {1})' -f $ChecksumsName, $dl.Code) }
    $listed = Read-Sums $sumsPath
    $covered = @($assetNames | Where-Object { $_ -cne $ChecksumsName -and $_ -cnotlike '*.minisig' })
    $other = @($assetNames | Where-Object { $_ -cne $ChecksumsName -and $_ -cne $SignatureName -and $_ -clike '*.minisig' })
    $notListed = @($covered | Where-Object { -not $listed.Contains($_) })
    $unknownListed = @($listed.Keys | Where-Object { $covered -cnotcontains $_ })
    if ($notListed.Count -gt 0) { Exit-Failed ('{0} does not list: {1}' -f $ChecksumsName, ($notListed -join ', ')) }
    if ($unknownListed.Count -gt 0) { Exit-Failed ('{0} lists files that are not assets: {1}' -f $ChecksumsName, ($unknownListed -join ', ')) }
    if ($other.Count -gt 0) { Exit-Failed ('the draft holds signature files besides {0}: {1}' -f $SignatureName, ($other -join ', ')) }
    $present = @(Get-ChildItem -LiteralPath $OutFull -File | ForEach-Object { $_.Name })
    # Files of earlier runs of this script are not assets
    $extra = @($present | Where-Object { $assetNames -cnotcontains $_ -and $_ -cne $SignatureName -and $_ -cne $AttestedName })
    if ($extra.Count -gt 0) { Exit-Failed ('{0} holds files that are not assets of the release: {1}; use an empty -OutDir' -f $OutFull, ($extra -join ', ')) }

    # Is a valid signature already there? Decided now, so a missing key stops the run before the download
    $alreadySigned = $false
    if (-not $Fresh -and (Test-Path -LiteralPath $sigPath -PathType Leaf)) {
        $code = Invoke-Native -Exe $secret -Arguments @('verify-file', '--pubkey', $PubFile, $sumsPath)
        $alreadySigned = ($code -eq 0)
        if (-not $alreadySigned) { Write-KLog 'WARN' $Ns ('msg="the existing {0} does not verify for the current {1}; it is replaced"' -f $SignatureName, $ChecksumsName) }
    }
    if (-not $alreadySigned) {
        if (-not $KeyFull) { Exit-Usage 'the update signing key is needed: pass -Key, set KeyFile in scripts\dev\release.local.ps1, or set KUNLUN_UPDATE_SIGNING_KEY' }
        if (-not (Test-Path -LiteralPath $KeyFull -PathType Leaf)) { Exit-Usage ('signing key not found: {0}' -f $KeyFull) }
    }

    # Download only what is missing or differs from SHA256SUMS
    $hashes = @{}
    $fetched = 0
    $kept = 0
    foreach ($a in $assets) {
        $n = [string]$a.name
        if ($n -ceq $ChecksumsName -or $n -clike '*.minisig') { continue }
        $path = Join-Path $OutFull $n
        $keep = $false
        if (-not $Fresh -and (Test-Path -LiteralPath $path -PathType Leaf)) {
            $h = Get-FileSha256 $path
            $keep = ($h -ceq $listed[$n] -and (Get-Item -LiteralPath $path).Length -eq [long]$a.size)
        }
        if ($keep) { $kept++; $hashes[$n] = $listed[$n]; continue }
        Write-KLog 'INFO' $Ns ('downloading file={0}' -f $n)
        $d = Invoke-Gh -GhArgs @('release', 'download', $Tag, '--repo', $Repo, '--dir', $OutFull, '-p', $n, '--clobber') -Console
        if ($d.Code -ne 0) { Exit-Failed ('gh release download of {0} failed (exit {1})' -f $n, $d.Code) }
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { Exit-Failed ('asset not downloaded: {0}' -f $n) }
        $size = (Get-Item -LiteralPath $path).Length
        if ([long]$a.size -ne $size) { Exit-Failed ('{0} is {1} bytes, the release lists {2}' -f $n, $size, $a.size) }
        $actual = Get-FileSha256 $path
        if ($actual -cne $listed[$n]) { Exit-Failed ('{0}: SHA-256 is {1}, {2} says {3}' -f $n, $actual, $ChecksumsName, $listed[$n]) }
        $hashes[$n] = $actual
        $fetched++
    }
    $hashes[$ChecksumsName] = Get-FileSha256 $sumsPath
    Write-KLog 'INFO' $Ns ('sha256sums=ok files={0} kept={1} downloaded={2}' -f $covered.Count, $kept, $fetched)

    # Attestations
    if ($SkipAttestation) {
        Write-KLog 'WARN' $Ns 'msg="attestations not verified (-SkipAttestation)"'
    }
    else {
        foreach ($n in @($covered + $ChecksumsName)) {
            if (Test-Attested $n $hashes[$n]) {
                Write-KLog 'INFO' $Ns ('attestation=cached file={0}' -f $n)
                continue
            }
            $v = Invoke-Gh -GhArgs @('attestation', 'verify', (Join-Path $OutFull $n), '--repo', $Repo, '--source-ref', ('refs/tags/' + $Tag)) -Console
            if ($v.Code -ne 0) { Exit-Failed ('gh attestation verify failed for {0} (exit {1}); the file was not built by the release workflow of {2} at {3}' -f $n, $v.Code, $Repo, $Tag) }
            Add-Attested $n $hashes[$n]
            Write-KLog 'INFO' $Ns ('attestation=ok file={0}' -f $n)
        }
    }

    # Sign and verify SHA256SUMS
    if ($alreadySigned) {
        Write-KLog 'INFO' $Ns ('msg="already signed: {0} verifies for the current {1}" file="{2}"' -f $SignatureName, $ChecksumsName, $sigPath)
    }
    else {
        $signArgs = @('sign-file', '--key', $KeyFull)
        if ($PasswordStdin) { $signArgs += '--password-stdin' }
        $signArgs += $sumsPath
        $code = Invoke-Native -Exe $secret -Arguments $signArgs
        if ($code -ne 0) { Exit-Failed ('kunlun-secret sign-file failed (exit {0})' -f $code) }
        $code = Invoke-Native -Exe $secret -Arguments @('verify-file', '--pubkey', $PubFile, $sumsPath)
        if ($code -ne 0) { Exit-Failed ('{0} does not verify against {1}: the signing key is not the key the App trusts' -f $SignatureName, $PubFile) }
        Write-KLog 'INFO' $Ns ('signed file="{0}"' -f $sigPath)
    }

    if ($Upload) {
        $same = $false
        if ($assetNames -ccontains $SignatureName) {
            $tmp = Join-Path ([System.IO.Path]::GetTempPath()) ('ks-sig-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
            New-Item -ItemType Directory -Path $tmp -Force | Out-Null
            try {
                $d = Invoke-Gh -GhArgs @('release', 'download', $Tag, '--repo', $Repo, '--dir', $tmp, '-p', $SignatureName, '--clobber') -Console
                if ($d.Code -ne 0) { Exit-Failed ('gh release download of the draft''s {0} failed (exit {1})' -f $SignatureName, $d.Code) }
                $same = Test-SameFile (Join-Path $tmp $SignatureName) $sigPath
            }
            finally {
                Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
            }
        }
        if ($same) {
            Write-KLog 'INFO' $Ns ('msg="the draft already holds this {0}; nothing uploaded"' -f $SignatureName)
        }
        else {
            $up = Invoke-Gh -GhArgs @('release', 'upload', $Tag, $sigPath, '--repo', $Repo, '--clobber') -Console
            if ($up.Code -ne 0) { Exit-Failed ('gh release upload failed (exit {0})' -f $up.Code) }
            Write-KLog 'INFO' $Ns ('uploaded={0} release={1}' -f $SignatureName, $Tag)
        }
    }
    else {
        Write-KLog 'INFO' $Ns ('msg="{0} stays in the output directory; run again with -Upload to attach it to the draft"' -f $SignatureName)
    }
}
else {
    # -LayoutOnly: the local files against the local SHA256SUMS, and the archives against attested.txt
    $listed = Read-Sums $sumsPath
    foreach ($f in @($winArchiveName, $macArchiveName)) {
        if (-not $listed.Contains($f)) { Exit-Failed ('{0} does not list {1}' -f $ChecksumsName, $f) }
    }
    $checked = 0
    foreach ($n in $listed.Keys) {
        $path = Join-Path $OutFull $n
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { continue }
        $actual = Get-FileSha256 $path
        if ($actual -cne $listed[$n]) { Exit-Failed ('{0}: SHA-256 is {1}, {2} says {3}' -f $n, $actual, $ChecksumsName, $listed[$n]) }
        $checked++
    }
    Write-KLog 'INFO' $Ns ('sha256sums=ok files_checked={0}' -f $checked)
    if ($SkipAttestation) {
        Write-KLog 'WARN' $Ns 'msg="attestations not required (-SkipAttestation)"'
    }
    else {
        foreach ($f in @($winArchiveName, $macArchiveName)) {
            if (-not (Test-Attested $f $listed[$f])) {
                Exit-Failed ('{0} is not recorded in {1}; run release-sign.ps1 -Version {2} to verify its attestation (or -SkipAttestation)' -f $f, $attestedPath, $Version)
            }
        }
    }
}

# ---------------------------------------------------------------- signed-update version directories
if ($UpdateLayout) {
    $todo = @()
    foreach ($p in @('windows', 'macos')) {
        $dir = Join-Path $layoutFull ('{0}\{1}' -f $p, $Version)
        if (Test-Path -LiteralPath (Join-Path $dir 'update-manifest.json.minisig') -PathType Leaf) {
            Write-KLog 'INFO' $Ns ('msg="{0} version directory is signed; left alone" version_dir="{1}"' -f $p, $dir)
        }
        elseif (Test-Path -LiteralPath (Join-Path $dir 'update-manifest.json') -PathType Leaf) {
            Write-KLog 'INFO' $Ns ('msg="{0} version directory exists; delete the directory to build it again" version_dir="{1}"' -f $p, $dir)
        }
        else {
            $todo += $p
        }
    }

    if ($todo.Count -gt 0) {
        $srcRoot = Join-Path $OutFull 'layout-src'
        $packOut = Join-Path $OutFull 'layout-pack'
        $winBin = ''
        $macBin = ''
        if ($todo -contains 'windows') {
            Expand-Archive2 -Archive $winArchive -Into (Join-Path $srcRoot 'windows')
            $winBin = Find-PackageDir -Root (Join-Path $srcRoot 'windows') -Name 'kunlun-trading-app.exe'
            foreach ($f in @((Join-Path $winBin 'kunlun-cli.exe'), (Join-Path $winBin 'licenses\THIRD_PARTY_LICENSES.html'))) {
                if (-not (Test-Path -LiteralPath $f -PathType Leaf)) { Exit-Failed ('the release package lacks {0}' -f $f) }
            }
        }
        if ($todo -contains 'macos') {
            Expand-Archive2 -Archive $macArchive -Into (Join-Path $srcRoot 'macos')
            $macBin = Find-PackageDir -Root (Join-Path $srcRoot 'macos') -Name 'kunlun-trading-app'
            foreach ($f in @((Join-Path $macBin 'kunlun-cli'), (Join-Path $macBin 'licenses/THIRD_PARTY_LICENSES.html'))) {
                if (-not (Test-Path -LiteralPath $f -PathType Leaf)) { Exit-Failed ('the release package lacks {0}' -f $f) }
            }
        }

        $wt = Join-Path ([System.IO.Path]::GetTempPath()) ('ks-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
        $psExe = (Get-Process -Id $PID).Path
        try {
            Write-KLog 'INFO' $Ns ('msg="temporary worktree at {0}" path="{1}"' -f $Tag, $wt)
            $add = Invoke-Git @('worktree', 'add', '--detach', $wt, $Tag) -WithError
            if ($add.Code -ne 0) { Exit-Failed ('git worktree add failed: {0}' -f ($add.Lines -join ' ')) }

            # The release connection file is git-ignored: the worktree gets the one of this checkout
            $wtConn = Get-AppConnectionProfilePath -RepoRoot $wt -ProfileName 'release'
            if (-not (Test-Path -LiteralPath $wtConn -PathType Leaf)) {
                New-Item -ItemType Directory -Path (Split-Path -Parent $wtConn) -Force | Out-Null
                Copy-Item -LiteralPath $connFile -Destination $wtConn
            }
            $notesFile = Join-Path $wt ('apps\kunlun-trading-app\package\release-notes\{0}.json' -f $Version)
            if (-not (Test-Path -LiteralPath $notesFile -PathType Leaf)) {
                $notesFile = ''
                Write-KLog 'WARN' $Ns ('msg="no release notes: apps\kunlun-trading-app\package\release-notes\{0}.json does not exist at {1}; the update is offered without notes"' -f $Version, $Tag)
            }

            if ($todo -contains 'windows') {
                Write-KLog 'INFO' $Ns 'msg="Windows version directory"'
                $packArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $wt 'scripts\dev\pack-client.ps1'),
                    '-BinDir', $winBin, '-ThirdPartyLicenses', (Join-Path $winBin 'licenses\THIRD_PARTY_LICENSES.html'),
                    '-Profile', 'release', '-Ca', $caFull, '-UpdateLayout', $layoutFull, '-OutDir', $packOut, '-NoArchive')
                if ($AllowExpiringCa) { $packArgs += '-AllowExpiringCa' }
                if ($notesFile) { $packArgs += @('-NotesFile', $notesFile) }
                $code = Invoke-Native -Exe $psExe -Arguments $packArgs -WorkDir $wt
                if ($code -ne 0) { Exit-Failed ('pack-client.ps1 -BinDir failed (exit {0}); its log above says why' -f $code) }
            }
            if ($todo -contains 'macos') {
                # A macOS executable cannot run on this machine: pack-client.sh looks for the update public keys
                # in its bytes instead of running it
                Write-KLog 'INFO' $Ns 'msg="macOS version directory"'
                $shArgs = @('scripts/dev/pack-client.sh', '--bin-dir', (ConvertTo-BashPath $macBin),
                    '--third-party-licenses', (ConvertTo-BashPath (Join-Path $macBin 'licenses/THIRD_PARTY_LICENSES.html')),
                    '--target', 'universal-apple-darwin', '--profile', 'release', '--ca', (ConvertTo-BashPath $caFull),
                    '--update-layout', (ConvertTo-BashPath $layoutFull), '--out-dir', (ConvertTo-BashPath $packOut),
                    '--no-archive')
                if ($AllowExpiringCa) { $shArgs += '--allow-expiring-ca' }
                if ($notesFile) { $shArgs += @('--notes-file', (ConvertTo-BashPath $notesFile)) }
                $code = Invoke-Native -Exe $bash -Arguments $shArgs -WorkDir $wt
                if ($code -ne 0) { Exit-Failed ('pack-client.sh --bin-dir failed (exit {0}); its log above says why' -f $code) }
            }
        }
        finally {
            Remove-TempWorktree -Path $wt
        }

        foreach ($p in $todo) {
            $manifest = Join-Path $layoutFull ('{0}\{1}\update-manifest.json' -f $p, $Version)
            if (-not (Test-Path -LiteralPath $manifest -PathType Leaf)) { Exit-Failed ('{0} was not written' -f $manifest) }
            Write-KLog 'INFO' $Ns ('version_dir="{0}" signed=no' -f (Split-Path -Parent $manifest))
        }
    }
}

# ---------------------------------------------------------------- next steps
Write-Host ''
Write-Host 'Next steps (printed, not run):'
if ($UpdateLayout) {
    Write-Host ('  .\scripts\dev\publish-update.ps1 -Version {0} -Build -Step sign,verify' -f $Version)
    Write-Host ('  .\scripts\dev\publish-update.ps1 -Version {0} -Upload -Target <target>   # local, or a target of scripts\dev\release.local.ps1' -f $Version)
}
if (-not $LayoutOnly) {
    if (-not $Upload) {
        Write-Host ('  .\scripts\dev\release-sign.ps1 -Version {0} -Upload   # attach {1} to the draft' -f $Version, $SignatureName)
    }
    Write-Host ('  gh release edit {0} --repo {1} --draft=false   # publishes the release; check the assets and the notes first' -f $Tag, $Repo)
}
exit 0
