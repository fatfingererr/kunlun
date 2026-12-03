<#
.SYNOPSIS
    Packages the trading App and kunlun-cli with a connection profile and its CA certificate (Windows PowerShell 5.1+).

.DESCRIPTION
    Output:
      <OutDir>\kunlun-trading-app-<version>-<target>[-<account>][-dev]\
        kunlun-trading-app[.exe]  trading App (fonts embedded)
        kunlun-cli[.exe]          command-line client for troubleshooting and scripts
        connection.env            connection settings of the profile (gateway address, backup ports, where the
                                  CA certificate is); part of the App, replaced by every update
        certs\ca.pem              gateway CA certificate of the profile (or -Ca); never part of an update
                                  (not with -Profile none)
        connection.env.example    template of connection.env, only with -Profile none
        certs\README.md           what to do when the CA certificate is missing or cannot be used
        docs\                     error-codes.md, protocols\client-v1.md, protocols\fix-dialect.md
        licenses\OFL.txt          license of the embedded fonts
        licenses\THIRD_PARTY_LICENSES.html  license texts of the Rust crates of the root workspace (cargo-about)
        .env.example, .env        settings template (no password); personal settings, only with -Account,
                                  -Password, -Lang or -Tz (the password only with -Password)
        README.md, LICENSE, NOTICE
        SHA256SUMS                checksums of every file except the protected paths (.env, ca.pem,
                                  certs\*.pem) and SHA256SUMS itself
        update-manifest.json      update manifest, only with -UpdateLayout
      <OutDir>\kunlun-trading-app-<version>-<target>[-<account>][-dev].zip for Windows targets, .tar.gz for
        other targets (requires tar.exe)
      <OutDir>\SHA256SUMS         one line per archive in <OutDir>; the line of this archive is replaced
      <UpdateLayout>\<platform>\<version>\  the package without certs\ca.pem and .env, only with -UpdateLayout

    <version> comes from [workspace.package] in the root Cargo.toml; <target> is the rustc target triple.
    README.md, .env.example and certs\README.md come from apps\kunlun-trading-app\package\.

    Steps: check-versions.ps1 (every version number equals <version>); cargo test --locked -p kunlun-client
    -p kunlun-trading-app (host target); cargo build --release --locked -p kunlun-trading-app -p kunlun-cli;
    assemble the directory without the CA and .env, licenses\THIRD_PARTY_LICENSES.html included; normalize
    every file except the executables to LF; private-key scan; SHA256SUMS; update-manifest.json and the copy
    into -UpdateLayout; then certs\ca.pem and .env; archive. The output of rustc -V is logged.

    Third-party licenses: licenses\THIRD_PARTY_LICENSES.html is -ThirdPartyLicenses when given, else the one
    of the version directory -BinDir names, else written by third-party-licenses.ps1 (cargo-about, installed
    with cargo install --locked cargo-about; whether it can run is checked before the build).

    Connection: -Profile release (the default) or dev takes configs\app-connection\<profile>.env as
    connection.env; -ConnectionFile takes another file. It must have a valid KUNLUN_GATEWAY_ADDR and a
    KUNLUN_TLS_CA that lists certs/ca.pem (an empty one means certs/ca.pem;ca.pem). A gateway address that is
    reachable from the internet in a file that git tracks is refused: such an address is never committed.
    -Profile dev names the package ...-dev; it connects to the local gateway of start-all.

    CA certificate: -Ca, else the profile's: dev takes logs\gateway-dev-ca.pem of the local cluster (new at every
    gateway start), release takes $env:KUNLUN_RELEASE_CA, else ReleaseCa of scripts\dev\release.local.ps1, else
    kunlun-ca\ca.pem in the user's home directory. It is copied to certs\ca.pem after these checks, any of which
    stops the run with exit code 2 before anything is written: the file exists; it holds at least one CERTIFICATE block and no PRIVATE KEY; every certificate is a CA
    (basic constraints CA:TRUE); release only: at least one certificate is valid now and the latest end of
    validity is at least 30 days away (-AllowExpiringCa accepts fewer). The log names the subject, the end of
    validity in UTC and UTC+08:00, the days left and the SHA-256 fingerprint.

    Neutral package: -Profile none builds the package that is published openly. It carries no connection and no
    CA: no connection.env, no certs\ca.pem, no ca.pem and no .env; instead connection.env.example (the keys of
    configs\app-connection\connection.env.example with a placeholder gateway address, to be replaced as a
    whole by the connection.env of the operator) and certs\README.md. The package and archive names are those
    of the release profile, without a suffix. Refused together with none (exit code 2, nothing written): -Ca,
    -ConnectionFile, -AllowExpiringCa, -Account, -Password, -Lang, -Tz, -UpdateLayout and -NotesFile (an update
    directory always carries the release connection.env). The release checks of -UpdateLayout (tag v<version>
    on HEAD, clean working tree, App version, update public keys) apply to it too, and -AllowUntagged turns
    them into warnings. SHA256SUMS covers every file of the package; the connection.env and certs\ca.pem a
    user adds later are protected paths and not part of it. With an archive, <OutDir> receives the archive
    only: the package directory is removed afterwards and no <OutDir>\SHA256SUMS is written or changed;
    -NoArchive keeps the directory. Other files of <OutDir>, such as the archives of other packages, are left
    alone.

    Personal settings: -Account, -Password, -Lang and -Tz write .env with exactly those keys; without them the
    package carries only .env.example. The connection never goes into .env. -Account makes a package for one
    client: the directory and archive names end in -<account>.
    -Password (requires -Account) stores the login password in .env in plain text, so the App logs in
    without typing it; anyone holding the package can then log in as that account. Leave it out for
    packages handed to clients.

    Private-key scan: no file other than the two executables may contain the text "PRIVATE KEY"; the
    executables may not contain a PEM private-key header ("-----BEGIN ... PRIVATE KEY"), because their
    TLS code carries the bare PEM label names. A hit removes the output of this run.

    Update layout: -UpdateLayout <dir> prepares the package as a release for the App's online update. It takes
    the release profile only: -Profile dev and -ConnectionFile are refused (exit code 2, nothing written). The
    target decides the platform, windows (*-windows-*) or macos (*-apple-darwin, universal-apple-darwin
    included); other targets are refused. The script writes update-manifest.json (UTF-8, LF) into the package
    directory before the CA and .env are added: format, app, version, platform, targets (aarch64-apple-darwin
    and x86_64-apple-darwin for universal-apple-darwin), published_at (UTC packing time), commit, entry (the App
    executable), env_template (.env.example), notes (-NotesFile), every file of the package except the
    manifest and its signature, sorted by path, with size, SHA-256 and exec (the two executables only), and
    build (rustc -V and the build host; left out with -BinDir, whose compiler is unknown). connection.env is
    one of those files, so every update replaces it. Every path must follow the manifest path rules (segments
    of A-Z a-z 0-9 . _ - separated by /, no . or .. segment, no segment ending in a dot, no Windows device name,
    no two paths differing only in letter case, no file that is also a directory of another), and no protected
    path (.env, ca.pem, certs and certs\*.pem, logs\, .update\, update-manifest.json and its .minisig) may be
    listed; at most 1000 files and 256 MiB. Then the package directory is copied to
    <dir>\<platform>\<version>\, through a temporary .incoming-<version> directory; an earlier copy of the same
    version is replaced, other versions are left alone. The copy must hold no *.pem and no .env file; only after
    it, certs\ca.pem and .env go into the package directory, so the archive to hand out is the version directory
    plus the CA (and .env). The copy is unsigned: kunlun-secret sign-update signs it on Windows, where the update
    signing key is kept, and kunlun-system serves only signed versions.

    Release checks of -UpdateLayout, before anything is written: the tag v<version> exists and points to
    HEAD, and git status --porcelain is empty. After the build: kunlun-trading-app --version prints
    <version>, and kunlun-trading-app --update-keys prints at least one update public key. -AllowUntagged
    turns the tag, clean-tree and key checks into warnings, for trial runs; such a package must not be
    published. The manifest's commit is the short HEAD, followed by -dirty when git status --porcelain
    lists anything; the build receives the same value as KUNLUN_APP_COMMIT, so the About window and the
    manifest agree. With -BinDir the executables keep the commit they were built from.

    -BinDir skips both cargo steps; it needs no Rust toolchain when the license texts come from
    -ThirdPartyLicenses or from the version directory it names. Without -Target it assumes the host
    platform, derived from the OS and CPU without rustc (x86_64-pc-windows-msvc or
    aarch64-pc-windows-msvc on Windows; <arch>-unknown-linux-gnu or <arch>-apple-darwin elsewhere);
    pass -Target when the executables were built for another target. The .exe suffix follows the target.
    -BinDir may be a version directory of an update layout, signed or not (for example
    dist\updates\windows\0.0.5): its update-manifest.json must name <version>, and both executables must have
    the size and SHA-256 it lists, so the package holds exactly the executables of that release; without
    -Target the target comes from the manifest. A connection.env there that differs from the profile's is
    reported as a warning.

    Relative paths in options resolve against the current directory. Any failure after the output
    directory was created removes the package directory, archive and update-layout copy of this run.

    Exit codes: 0 success; 1 build, test or packaging failure (a private key in the package included);
    2 invalid options or inputs, or a release check that fails before the build (nothing is written).

    cargo always runs from this PowerShell script because Git Bash /usr/bin/link shadows MSVC link.exe. The
    cargo build gets --remap-path-prefix flags after the caller's own (scripts\lib\remap-paths.ps1), so the
    executables carry no path of this machine.

.PARAMETER OutDir
    Output directory (default: dist in the repository root).

.PARAMETER Target
    Target triple (default: host). A target other than the host is built with cargo --target.

.PARAMETER SkipTests
    Skips cargo test.

.PARAMETER NoArchive
    Creates only the directory, without an archive.

.PARAMETER BinDir
    Directory holding built kunlun-trading-app and kunlun-cli executables, or a version directory of an
    update layout; skips cargo test and cargo build.

.PARAMETER Profile
    Connection profile: release (default), dev (the local cluster of start-all; the package name ends in
    -dev, and -UpdateLayout refuses it) or none (a neutral package without connection and CA; see
    "Neutral package").

.PARAMETER ConnectionFile
    Connection file to package as connection.env instead of configs\app-connection\<profile>.env; the profile
    still decides the CA source and its checks. Refused with -UpdateLayout.

.PARAMETER Ca
    Gateway CA certificate (PEM) to package as certs\ca.pem instead of the profile's.

.PARAMETER AllowExpiringCa
    Accepts a release CA with fewer than 30 days left (a warning instead of a refusal).

.PARAMETER Account
    11-character account (4 ASCII letters or digits, then 7 digits), written as KUNLUN_ACCOUNT; makes a
    package for one client.

.PARAMETER Password
    Login password of -Account, written as KUNLUN_PASSWORD in plain text (1-256 bytes, no control
    characters). For personal and test packages only; it also stays in the shell history.

.PARAMETER Lang
    Default interface language, en or zh-CN (Simplified Chinese), written as KUNLUN_GUI_LANG.

.PARAMETER Tz
    Display time zone (IANA name such as Asia/Shanghai), written as KUNLUN_GUI_TZ; the App checks that the
    zone exists when it starts.

.PARAMETER UpdateLayout
    Root directory of an update layout (created when missing): writes update-manifest.json and copies the
    package directory without the CA and .env to <UpdateLayout>\<platform>\<version>\, unsigned. Release
    profile only; see "Update layout" and "Release checks" above.

.PARAMETER AllowUntagged
    With -UpdateLayout or -Profile none: a missing or misplaced tag v<version>, a working tree that is not
    clean, and an App without update public keys only warn instead of stopping the run. For trial runs; never publish
    the result.

.PARAMETER NotesFile
    With -UpdateLayout: release notes copied into the manifest's notes, shown when the update is offered;
    without it the manifest has no notes. A UTF-8 JSON object (at most 64 KiB) with the optional string
    fields en and zh-CN, at least one of them, neither empty. Other fields, values of another type, raw
    control characters in a string, and \u escapes of non-ASCII characters (write such characters as
    they are) are refused. The zh-CN text must be encodable in GB2312, the character set of the App's
    Chinese font. The notes of each release are kept in
    apps\kunlun-trading-app\package\release-notes\<version>.json.

.PARAMETER ThirdPartyLicenses
    THIRD_PARTY_LICENSES.html to package as licenses\THIRD_PARTY_LICENSES.html instead of generating one with
    cargo-about (for example the one third-party-licenses.ps1 wrote for the same commit).

.PARAMETER Help
    Shows this help (also -h or --help).

.PARAMETER ExtraArgs
    Receives --help; any other unrecognized argument stops the script with exit code 2.

.EXAMPLE
    .\scripts\dev\pack-client.ps1

.EXAMPLE
    .\scripts\dev\pack-client.ps1 -Profile dev -SkipTests -Lang zh-CN

.EXAMPLE
    .\scripts\dev\pack-client.ps1 -BinDir target\release -Ca <ca-dir>\ca.pem -Account A0010000001 -Lang zh-CN

.EXAMPLE
    .\scripts\dev\pack-client.ps1 -UpdateLayout dist\updates -Ca <ca-dir>\ca.pem -NotesFile apps\kunlun-trading-app\package\release-notes\0.0.5.json

.EXAMPLE
    .\scripts\dev\pack-client.ps1 -BinDir dist\updates\windows\0.0.5

.EXAMPLE
    .\scripts\dev\pack-client.ps1 -Profile none
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string]$OutDir = '',
    [string]$Target = '',
    [switch]$SkipTests,
    [switch]$NoArchive,
    [string]$BinDir = '',
    [string]$Profile = 'release',
    [string]$ConnectionFile = '',
    [string]$Ca = '',
    [switch]$AllowExpiringCa,
    [string]$Account = '',
    [string]$Password = '',
    [string]$Lang = '',
    [string]$Tz = '',
    [string]$UpdateLayout = '',
    [switch]$AllowUntagged,
    [string]$NotesFile = '',
    [string]$ThirdPartyLicenses = '',
    [Alias('h')][switch]$Help,
    [Parameter(ValueFromRemainingArguments = $true, DontShow = $true)][string[]]$ExtraArgs
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
. (Join-Path $RepoRoot 'scripts\lib\klog.ps1')
. (Join-Path $PSScriptRoot 'app-connection.ps1')
. (Join-Path $RepoRoot 'scripts\lib\remap-paths.ps1')

$Executables = @('kunlun-trading-app', 'kunlun-cli')
# Package files copied from the repository: source (relative to the repository root), destination (relative to the package)
$PackageFiles = @(
    @('LICENSE', 'LICENSE'),
    @('NOTICE', 'NOTICE'),
    @('apps/kunlun-trading-app/package/README.md', 'README.md'),
    @('apps/kunlun-trading-app/package/.env.example', '.env.example'),
    @('apps/kunlun-trading-app/package/certs/README.md', 'certs/README.md'),
    @('apps/kunlun-trading-app/assets/fonts/OFL.txt', 'licenses/OFL.txt'),
    @('docs/error-codes.md', 'docs/error-codes.md'),
    @('docs/protocols/client-v1.md', 'docs/protocols/client-v1.md'),
    @('docs/protocols/fix-dialect.md', 'docs/protocols/fix-dialect.md')
)

$Utf8NoBom = New-Object System.Text.UTF8Encoding -ArgumentList $false
# Latin-1 maps every byte to one char, so text searches and CRLF rewrites preserve UTF-8 and binary content
$Latin1 = [System.Text.Encoding]::GetEncoding(28591)
$script:CleanupPaths = @()

# Update layout: the manifest and its signature, the limits a manifest must stay within, the target of a
# macOS universal binary and its two triples (the rules of kunlun_common::client_update)
$ManifestName = 'update-manifest.json'
$SignatureName = 'update-manifest.json.minisig'
$MaxManifestFiles = 1000
$MaxManifestSize = [long]256 * 1024 * 1024
$MaxNotesBytes = 64 * 1024
$UniversalTarget = 'universal-apple-darwin'
$UniversalTriples = @('aarch64-apple-darwin', 'x86_64-apple-darwin')
# Windows device names, compared with the part of a path segment before its first dot
$DeviceNames = @('con', 'prn', 'aux', 'nul', 'com0', 'com1', 'com2', 'com3', 'com4', 'com5', 'com6', 'com7', 'com8',
    'com9', 'lpt0', 'lpt1', 'lpt2', 'lpt3', 'lpt4', 'lpt5', 'lpt6', 'lpt7', 'lpt8', 'lpt9')
# Seconds the App executable gets to answer --version or --update-keys
$AppProbeSeconds = 30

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

function Get-HostTriple {
    param([string[]]$Lines)
    foreach ($line in $Lines) {
        if ($line -match '^host:\s*(\S+)') { return $Matches[1] }
    }
    return ''
}

# Host target derived from the OS and CPU, for -BinDir on machines without a Rust toolchain
function Get-HostTripleWithoutRustc {
    if ($env:OS -eq 'Windows_NT') {
        $arch = $env:PROCESSOR_ARCHITEW6432
        if ([string]::IsNullOrEmpty($arch)) { $arch = $env:PROCESSOR_ARCHITECTURE }
        if ($arch -eq 'ARM64') { return 'aarch64-pc-windows-msvc' }
        return 'x86_64-pc-windows-msvc'
    }
    $machine = (& uname -m).Trim()
    if ($machine -eq 'arm64') { $machine = 'aarch64' }
    if ((& uname -s).Trim() -eq 'Darwin') { return ('{0}-apple-darwin' -f $machine) }
    return ('{0}-unknown-linux-gnu' -f $machine)
}

# A path relative to the repository root when it lies inside it
function Get-ShownPath {
    param([string]$Path)
    $root = $RepoRoot.TrimEnd('\') + '\'
    if ($Path.StartsWith($root, [StringComparison]::OrdinalIgnoreCase)) { return $Path.Substring($root.Length) }
    return $Path
}

# Property of a parsed JSON object; $null when it is missing
function Get-JsonProp {
    param($Object, [string]$Name)
    if ($null -eq $Object) { return $null }
    $prop = $Object.PSObject.Properties[$Name]
    if ($null -eq $prop) { return $null }
    return $prop.Value
}

# Relative paths of the files under $Root whose name ends in .pem or is .env (letter case ignored)
function Get-ForbiddenUpdateFiles {
    param([string]$Root)
    $hits = @()
    foreach ($rel in (Get-RelativeFiles $Root)) {
        $leaf = $rel.Split('/')[-1].ToLowerInvariant()
        if ($leaf.EndsWith('.pem') -or $leaf -ceq '.env') { $hits += $rel }
    }
    return , $hits
}

# Double-quoted .env value: common's loader takes it verbatim apart from the \\ \" \$ escapes
function ConvertTo-EnvQuoted {
    param([string]$Value)
    return '"' + $Value.Replace('\', '\\').Replace('"', '\"').Replace('$', '\$') + '"'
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

# Whether $Path is $Dir or lies inside it (full paths, letter case ignored)
function Test-PathInside {
    param([string]$Path, [string]$Dir)
    $p = $Path.TrimEnd('\') + '\'
    $d = $Dir.TrimEnd('\') + '\'
    return $p.StartsWith($d, [StringComparison]::OrdinalIgnoreCase)
}

# Platform directory of an update layout for a target triple; '' when updates do not serve the target
function Get-UpdatePlatform {
    param([string]$Triple)
    if ($Triple -clike '*-windows-*') { return 'windows' }
    if ($Triple -clike '*-apple-darwin') { return 'macos' }
    return ''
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

# The JSON string literal that starts with the quote at $Start of $Text, as -NotesFile accepts it.
# Returns Problem ('' when the literal is accepted), End (index after the closing quote), Literal (the
# literal as written, quotes included) and Plain (its characters without the escape sequences, which
# stand only for ASCII characters).
function Read-JsonStringLiteral {
    param([string]$Text, [int]$Start)
    $plain = New-Object System.Text.StringBuilder
    $i = $Start + 1
    while ($true) {
        if ($i -ge $Text.Length) { return @{ Problem = 'a string is not terminated' } }
        $c = $Text[$i]
        if ($c -ceq [char]'"') { break }
        if ($c -ceq [char]'\') {
            if ($i + 1 -ge $Text.Length) { return @{ Problem = 'a string is not terminated' } }
            $e = $Text[$i + 1]
            if ('"\/bfnrt'.IndexOf($e) -ge 0) {
                $i += 2
                continue
            }
            if ($e -ceq [char]'u') {
                $hex = ''
                if ($i + 6 -le $Text.Length) { $hex = $Text.Substring($i + 2, 4) }
                if ($hex -cnotmatch '^[0-9A-Fa-f]{4}\z') { return @{ Problem = 'invalid \u escape' } }
                if ([Convert]::ToInt32($hex, 16) -ge 0x80) {
                    return @{ Problem = ('\u{0} stands for a non-ASCII character; write the character itself (UTF-8)' -f $hex) }
                }
                $i += 6
                continue
            }
            return @{ Problem = ('invalid escape \{0}' -f $e) }
        }
        if ([int]$c -lt 0x20 -or [int]$c -eq 0x7F) {
            return @{ Problem = 'a control character inside a string; write line breaks and tabs as \n and \t' }
        }
        [void]$plain.Append($c)
        $i++
    }
    return @{ Problem = ''; End = $i + 1; Literal = $Text.Substring($Start, $i + 1 - $Start); Plain = $plain.ToString() }
}

# GB2312 (code page 20936) that throws on characters it cannot encode
function Get-Gb2312Encoding {
    $encoderFallback = [System.Text.EncoderFallback]::ExceptionFallback
    $decoderFallback = [System.Text.DecoderFallback]::ExceptionFallback
    try {
        return [System.Text.Encoding]::GetEncoding(20936, $encoderFallback, $decoderFallback)
    }
    catch {
        # PowerShell 7 runs on .NET, which provides code pages only through this provider
        [System.Text.Encoding]::RegisterProvider([System.Text.CodePagesEncodingProvider]::Instance)
        return [System.Text.Encoding]::GetEncoding(20936, $encoderFallback, $decoderFallback)
    }
}

# Release notes of -NotesFile, checked against its rules: one @(field, literal) pair per field, en
# before zh-CN, where literal is the JSON string exactly as the file writes it. Stops the run with
# exit code 2 when the file breaks a rule.
function Read-ReleaseNotes {
    param([string]$Path)
    $ns = 'pack.notes'
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        Exit-Pack 2 $ns ('msg="release notes file not found" path="{0}"' -f $Path)
    }
    $bytes = [System.IO.File]::ReadAllBytes($Path)
    if ($bytes.Length -gt $MaxNotesBytes) {
        Exit-Pack 2 $ns ('msg="release notes file is larger than {0} bytes" path="{1}"' -f $MaxNotesBytes, $Path)
    }
    $strictUtf8 = New-Object System.Text.UTF8Encoding -ArgumentList $false, $true
    try { $text = $strictUtf8.GetString($bytes) }
    catch { Exit-Pack 2 $ns ('msg="release notes file is not UTF-8" path="{0}"' -f $Path) }
    $i = 0
    if ($text.Length -gt 0 -and [int]$text[0] -eq 0xFEFF) { $i = 1 }
    $wsChars = " `t`r`n"
    $fields = @{}
    $problem = ''
    $state = 'open'
    while ($problem -eq '' -and $state -ne 'done') {
        while ($i -lt $text.Length -and $wsChars.IndexOf($text[$i]) -ge 0) { $i++ }
        $c = ''
        if ($i -lt $text.Length) { $c = [string]$text[$i] }
        switch ($state) {
            'open' {
                if ($c -cne '{') { $problem = 'expected a JSON object'; break }
                $i++
                while ($i -lt $text.Length -and $wsChars.IndexOf($text[$i]) -ge 0) { $i++ }
                if ($i -lt $text.Length -and $text[$i] -ceq [char]'}') { $problem = 'the object is empty; give en, zh-CN or both'; break }
                $state = 'key'
            }
            'key' {
                if ($c -cne '"') { $problem = 'expected a field name'; break }
                $key = Read-JsonStringLiteral -Text $text -Start $i
                if ($key.Problem) { $problem = $key.Problem; break }
                $i = $key.End
                $name = $key.Literal.Substring(1, $key.Literal.Length - 2)
                if ($key.Literal -cne '"en"' -and $key.Literal -cne '"zh-CN"') { $problem = ('unknown field {0}; only en and zh-CN' -f $name); break }
                if ($fields.ContainsKey($name)) { $problem = ('field {0} appears twice' -f $name); break }
                $state = 'colon'
            }
            'colon' {
                if ($c -cne ':') { $problem = ('expected : after {0}' -f $name); break }
                $i++
                $state = 'value'
            }
            'value' {
                if ($c -cne '"') { $problem = ('the value of {0} is not a string' -f $name); break }
                $value = Read-JsonStringLiteral -Text $text -Start $i
                if ($value.Problem) { $problem = $value.Problem; break }
                $i = $value.End
                if ($value.Plain.Replace(' ', '') -ceq '') { $problem = ('the value of {0} is empty' -f $name); break }
                $fields[$name] = $value
                $state = 'next'
            }
            'next' {
                $i++
                if ($c -ceq ',') { $state = 'key' }
                elseif ($c -ceq '}') { $state = 'end' }
                else { $problem = ('expected , or } after the value of {0}' -f $name) }
            }
            'end' {
                if ($c -ne '') { $problem = 'text after the JSON object' } else { $state = 'done' }
            }
        }
    }
    if ($problem) {
        Exit-Pack 2 $ns ('msg="{0}" path="{1}"' -f $problem, $Path)
    }
    if ($fields.ContainsKey('zh-CN')) {
        $zh = $fields['zh-CN'].Plain
        $gb2312 = Get-Gb2312Encoding
        try { $null = $gb2312.GetBytes($zh) }
        catch {
            $bad = ''
            foreach ($ch in $zh.ToCharArray()) {
                try { $null = $gb2312.GetBytes([string]$ch) }
                catch {
                    $bad = 'U+{0:X4}' -f [int]$ch
                    break
                }
            }
            Exit-Pack 2 $ns ('msg="the zh-CN text has a character outside GB2312, which the App''s Chinese font may lack" char={0} path="{1}"' -f $bad, $Path)
        }
    }
    $notes = @()
    foreach ($name in @('en', 'zh-CN')) {
        if ($fields.ContainsKey($name)) { $notes += , @($name, $fields[$name].Literal) }
    }
    return , $notes
}

# Exit code and standard output lines of git run in the repository; its error output is discarded
function Invoke-Git {
    param([string[]]$GitArgs)
    $ErrorActionPreference = 'Continue'
    $out = @(& git -C $RepoRoot @GitArgs 2>$null)
    return @{ Code = $LASTEXITCODE; Lines = @($out | ForEach-Object { [string]$_ }) }
}

# Runs an executable with one argument, without a window and for at most $AppProbeSeconds seconds.
# Returns Code (the exit code; -1 when it cannot be started or does not finish in time, which ends it),
# Lines (non-empty lines of its standard output) and Problem.
function Invoke-Probe {
    param([string]$Path, [string]$Argument)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Path
    $psi.Arguments = $Argument
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    try { $proc = [System.Diagnostics.Process]::Start($psi) }
    catch {
        $ex = $_.Exception
        if ($null -ne $ex.InnerException) { $ex = $ex.InnerException }
        return @{ Code = -1; Lines = @(); Problem = ('cannot run it on this machine: {0}' -f $ex.Message) }
    }
    try {
        $stderr = $proc.StandardError.ReadToEndAsync()
        $stdout = $proc.StandardOutput.ReadToEndAsync()
        if (-not $proc.WaitForExit($AppProbeSeconds * 1000)) {
            try { $proc.Kill() } catch { }
            return @{ Code = -1; Lines = @(); Problem = ('no answer within {0} seconds' -f $AppProbeSeconds) }
        }
        $proc.WaitForExit()
        $null = $stderr.Result
        $lines = @($stdout.Result -split "`r?`n" | Where-Object { $_ -ne '' })
        return @{ Code = $proc.ExitCode; Lines = $lines; Problem = '' }
    }
    finally { $proc.Dispose() }
}

# A failed release check: a warning with -AllowUntagged, otherwise the end of the run with exit code $Code
function Stop-ReleaseCheck {
    param([int]$Code, [string]$Message)
    if ($AllowUntagged) {
        Write-KLog 'WARN' 'pack.release' ('msg="{0}; allowed by -AllowUntagged, never publish this package"' -f $Message)
        return
    }
    Exit-Pack $Code 'pack.release' ('msg="{0}"' -f $Message)
}

# Why a manifest path breaks the manifest path rules; '' when it follows them
function Get-ManifestPathProblem {
    param([string]$Path)
    if ($Path -ceq '') { return 'empty path' }
    foreach ($segment in $Path.Split('/')) {
        if ($segment -ceq '') { return 'empty segment' }
        if ($segment -ceq '.' -or $segment -ceq '..') { return 'dot segment' }
        if ($segment -cnotmatch '^[A-Za-z0-9._-]+\z') { return 'character outside A-Z a-z 0-9 . _ -' }
        if ($segment.EndsWith('.')) { return 'segment ends with a dot' }
        if ($DeviceNames -ccontains $segment.Split('.')[0].ToLowerInvariant()) { return 'Windows device name' }
    }
    return ''
}

# Whether a path that follows the manifest path rules is protected (never part of an update)
function Test-ProtectedPath {
    param([string]$Path)
    $segments = $Path.ToLowerInvariant().Split('/')
    $first = $segments[0]
    if ($first -ceq 'logs' -or $first -ceq '.update') { return $true }
    if ($segments.Count -eq 1) {
        return (@('.env', 'ca.pem', 'certs', $ManifestName, $SignatureName) -ccontains $first)
    }
    return ($first -ceq 'certs' -and $segments[$segments.Count - 1].EndsWith('.pem'))
}

# Writes update-manifest.json into the package directory (see "Update layout" in the help)
function Write-UpdateManifest {
    param([string]$PkgDir, [hashtable]$Info)
    $ns = 'pack.manifest'
    $files = @()
    $total = [long]0
    $folded = New-Object 'System.Collections.Generic.HashSet[string]' -ArgumentList ([StringComparer]::Ordinal)
    $foldedDirs = New-Object 'System.Collections.Generic.HashSet[string]' -ArgumentList ([StringComparer]::Ordinal)
    foreach ($rel in (Get-RelativeFiles $PkgDir)) {
        if ($rel -ceq $ManifestName -or $rel -ceq $SignatureName) { continue }
        $problem = Get-ManifestPathProblem $rel
        if ($problem) { Exit-Pack 1 $ns ('msg="a package path breaks the manifest path rules: {0}" path="{1}"' -f $problem, $rel) }
        if (Test-ProtectedPath $rel) { Exit-Pack 1 $ns ('msg="a protected path cannot be part of an update" path="{0}"' -f $rel) }
        $lower = $rel.ToLowerInvariant()
        if (-not $folded.Add($lower)) { Exit-Pack 1 $ns ('msg="two package paths differ only in letter case" path="{0}"' -f $rel) }
        for ($k = $lower.IndexOf('/'); $k -ge 0; $k = $lower.IndexOf('/', $k + 1)) { [void]$foldedDirs.Add($lower.Substring(0, $k)) }
        $full = Join-Path $PkgDir $rel
        $size = (Get-Item -LiteralPath $full).Length
        $total += $size
        $files += , @($rel, $size, (Get-Sha256 $full), ($Info.Executables -ccontains $rel))
    }
    foreach ($f in $files) {
        if ($foldedDirs.Contains($f[0].ToLowerInvariant())) {
            Exit-Pack 1 $ns ('msg="a package path is a file and also a directory of another file" path="{0}"' -f $f[0])
        }
    }
    if ($files.Count -gt $MaxManifestFiles) { Exit-Pack 1 $ns ('msg="the package has more than {0} files" files={1}' -f $MaxManifestFiles, $files.Count) }
    if ($total -gt $MaxManifestSize) { Exit-Pack 1 $ns ('msg="the package is larger than {0} bytes" bytes={1}' -f $MaxManifestSize, $total) }
    foreach ($required in @($Info.Entry, '.env.example', 'connection.env')) {
        if (-not ($files | Where-Object { $_[0] -ceq $required })) { Exit-Pack 1 $ns ('msg="the package lacks a file the manifest names" path="{0}"' -f $required) }
    }

    $inv = [Globalization.CultureInfo]::InvariantCulture
    $lines = @(
        '{',
        '  "format": 1,',
        '  "app": "kunlun-trading-app",',
        ('  "version": {0},' -f (ConvertTo-JsonString $Info.Version)),
        ('  "platform": {0},' -f (ConvertTo-JsonString $Info.Platform)),
        ('  "targets": [{0}],' -f (($Info.Targets | ForEach-Object { ConvertTo-JsonString $_ }) -join ', ')),
        ('  "published_at": {0},' -f (ConvertTo-JsonString ([DateTime]::UtcNow.ToString("yyyy-MM-dd'T'HH:mm:ss'Z'", $inv)))),
        ('  "commit": {0},' -f (ConvertTo-JsonString $Info.Commit)),
        ('  "entry": {0},' -f (ConvertTo-JsonString $Info.Entry)),
        '  "env_template": ".env.example",'
    )
    if ($Info.Notes.Count -gt 0) {
        $lines += '  "notes": {'
        for ($k = 0; $k -lt $Info.Notes.Count; $k++) {
            $sep = ','
            if ($k -eq $Info.Notes.Count - 1) { $sep = '' }
            $lines += ('    {0}: {1}{2}' -f (ConvertTo-JsonString $Info.Notes[$k][0]), $Info.Notes[$k][1], $sep)
        }
        $lines += '  },'
    }
    $lines += '  "files": ['
    for ($k = 0; $k -lt $files.Count; $k++) {
        $f = $files[$k]
        $exec = ''
        if ($f[3]) { $exec = ', "exec": true' }
        $sep = ','
        if ($k -eq $files.Count - 1) { $sep = '' }
        $lines += ('    {{"path": {0}, "size": {1}, "sha256": "{2}"{3}}}{4}' -f (ConvertTo-JsonString $f[0]), ([long]$f[1]).ToString($inv), $f[2], $exec, $sep)
    }
    if ($Info.Rustc) {
        $lines += '  ],'
        $lines += ('  "build": {{"rustc": {0}, "host": {1}}}' -f (ConvertTo-JsonString $Info.Rustc), (ConvertTo-JsonString $Info.BuildHost))
    }
    else {
        $lines += '  ]'
    }
    $lines += '}'
    Write-LfText -Path (Join-Path $PkgDir $ManifestName) -Lines $lines
    Write-KLog 'INFO' $ns ('files={0} bytes={1} targets="{2}" commit={3} notes="{4}"' -f $files.Count, $total, ($Info.Targets -join ','), $Info.Commit, (($Info.Notes | ForEach-Object { $_[0] }) -join ','))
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

if ([string]::IsNullOrEmpty($OutDir)) { $OutDir = Join-Path $RepoRoot 'dist' }
$outFull = Resolve-UserPath $OutDir

if (@('dev', 'release', 'none') -cnotcontains $Profile) {
    Exit-Pack 2 'pack.args' ('msg="-Profile must be dev, release or none" value="{0}"' -f $Profile)
}

# A neutral package carries neither a connection nor a CA nor personal settings
if ($Profile -ceq 'none') {
    $refused = [ordered]@{
        '-Ca' = $Ca; '-ConnectionFile' = $ConnectionFile; '-Account' = $Account; '-Password' = $Password
        '-Lang' = $Lang; '-Tz' = $Tz; '-UpdateLayout' = $UpdateLayout; '-NotesFile' = $NotesFile
    }
    foreach ($name in $refused.Keys) {
        if ($refused[$name]) {
            Exit-Pack 2 'pack.args' ('msg="-Profile none is refused together with {0}: a neutral package carries no connection, CA or personal settings"' -f $name)
        }
    }
    if ($AllowExpiringCa) {
        Exit-Pack 2 'pack.args' 'msg="-Profile none is refused together with -AllowExpiringCa: a neutral package carries no CA"'
    }
}

# An update root serves every client: only the release profile goes there, and never a CA or a .env
$layoutFull = ''
$notes = @()
if ($UpdateLayout) {
    if ($Profile -cne 'release') {
        Exit-Pack 2 'pack.args' 'msg="-UpdateLayout takes the release profile only; a -Profile dev package is for local tests and never reaches an update root"'
    }
    if ($ConnectionFile) {
        Exit-Pack 2 'pack.args' 'msg="-UpdateLayout takes the release profile only; leave out -ConnectionFile"'
    }
    $layoutFull = Resolve-UserPath $UpdateLayout
    if (Test-Path -LiteralPath $layoutFull -PathType Leaf) {
        Exit-Pack 2 'pack.args' ('msg="-UpdateLayout is a file" path="{0}"' -f $layoutFull)
    }
    if ($NotesFile) { $notes = Read-ReleaseNotes (Resolve-UserPath $NotesFile) }
}
elseif ($NotesFile) {
    Exit-Pack 2 'pack.args' 'msg="-NotesFile needs -UpdateLayout"'
}
elseif ($AllowUntagged -and $Profile -cne 'none') {
    Exit-Pack 2 'pack.args' 'msg="-AllowUntagged needs -UpdateLayout or -Profile none"'
}

if ($Target -and $Target -cnotmatch '^[A-Za-z0-9._-]+\z') {
    Exit-Pack 2 'pack.args' ('msg="invalid -Target" value="{0}"' -f $Target)
}
if ($Account -and $Account -cnotmatch '^[A-Za-z0-9]{4}[0-9]{7}\z') {
    Exit-Pack 2 'pack.args' ('msg="-Account must be 4 ASCII letters or digits followed by 7 digits" value="{0}"' -f $Account)
}
if ($Lang -and $Lang -cne 'en' -and $Lang -cne 'zh-CN') {
    Exit-Pack 2 'pack.args' ('msg="-Lang must be en or zh-CN" value="{0}"' -f $Lang)
}
if ($Tz -and $Tz -cnotmatch '^[A-Za-z][A-Za-z0-9_+/-]*\z') {
    Exit-Pack 2 'pack.args' ('msg="-Tz must be an IANA time zone name such as Asia/Shanghai" value="{0}"' -f $Tz)
}
if ($Password) {
    if (-not $Account) {
        Exit-Pack 2 'pack.args' 'msg="-Password needs -Account (the password belongs to one account)"'
    }
    if ($Password -match '[\x00-\x1F\x7F]') {
        Exit-Pack 2 'pack.args' 'msg="-Password must not contain control characters"'
    }
    if ($Utf8NoBom.GetByteCount($Password) -gt 256) {
        Exit-Pack 2 'pack.args' 'msg="-Password is longer than 256 bytes"'
    }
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
    $caBytes = [System.IO.File]::ReadAllBytes($caSource.Path)
}

$binFull = ''
$binManifest = $null
if ($BinDir) {
    $binFull = Resolve-UserPath $BinDir
    if (-not (Test-Path -LiteralPath $binFull -PathType Container)) {
        Exit-Pack 2 'pack.args' ('msg="-BinDir is not a directory" path="{0}"' -f $binFull)
    }
    # A version directory of an update layout: its manifest pins the executables
    $binManifestPath = Join-Path $binFull $ManifestName
    if (Test-Path -LiteralPath $binManifestPath -PathType Leaf) {
        try { $binManifest = [System.IO.File]::ReadAllText($binManifestPath, $Utf8NoBom) | ConvertFrom-Json }
        catch { $binManifest = $null }
        if ($null -eq $binManifest) {
            Exit-Pack 2 'pack.args' ('msg="the update-manifest.json of -BinDir is not JSON" path="{0}"' -f $binManifestPath)
        }
    }
}

foreach ($f in $PackageFiles) {
    if (-not (Test-Path -LiteralPath (Join-Path $RepoRoot $f[0]) -PathType Leaf)) {
        Exit-Pack 1 'pack.args' ('msg="package source missing" path="{0}"' -f (Join-Path $RepoRoot $f[0]))
    }
}

# ---------------------------------------------------------------- third-party licenses
# licenses\THIRD_PARTY_LICENSES.html: -ThirdPartyLicenses, else the one of the version directory -BinDir names,
# else written by cargo-about while the package is assembled
$licensesFile = ''
$binLicenses = ''
if ($binFull) { $binLicenses = Join-Path $binFull 'licenses\THIRD_PARTY_LICENSES.html' }
if ($ThirdPartyLicenses) {
    $licensesFile = Resolve-UserPath $ThirdPartyLicenses
    if (-not (Test-Path -LiteralPath $licensesFile -PathType Leaf)) {
        Exit-Pack 2 'pack.args' ('msg="-ThirdPartyLicenses is not a file" path="{0}"' -f $licensesFile)
    }
}
elseif ($null -ne $binManifest -and (Test-Path -LiteralPath $binLicenses -PathType Leaf)) {
    $licensesFile = $binLicenses
}
else {
    & (Join-Path $PSScriptRoot 'third-party-licenses.ps1') -Check
    if ($LASTEXITCODE -ne 0) {
        Exit-Pack 1 'pack.licenses' 'msg="cargo-about is needed for licenses\THIRD_PARTY_LICENSES.html; install it, or pass -ThirdPartyLicenses <file>"'
    }
}

# ---------------------------------------------------------------- version
& (Join-Path $PSScriptRoot 'check-versions.ps1')
if ($LASTEXITCODE -ne 0) {
    Exit-Pack 1 'pack.version' 'msg="the version numbers of the repository differ; see check-versions.ps1"'
}
$tomlText = [System.IO.File]::ReadAllText((Join-Path $RepoRoot 'Cargo.toml'), [System.Text.Encoding]::UTF8)
$verMatch = [regex]::Match($tomlText, '(?ms)^\[workspace\.package\][^\[]*?^version\s*=\s*"([^"]+)"')
if (-not $verMatch.Success) {
    Exit-Pack 1 'pack.version' 'msg="cannot read [workspace.package] version from Cargo.toml"'
}
$Version = $verMatch.Groups[1].Value

# ---------------------------------------------------------------- target
$rustcVersion = ''
$hostTriple = ''
if ($binFull) {
    if (-not $Target -and $null -ne $binManifest) {
        $mTargets = @(Get-JsonProp $binManifest 'targets' | ForEach-Object { [string]$_ })
        if ([string](Get-JsonProp $binManifest 'platform') -ceq 'macos' -and $mTargets.Count -gt 1) { $Target = $UniversalTarget }
        elseif ($mTargets.Count -eq 1) { $Target = $mTargets[0] }
    }
    if (-not $Target) { $Target = Get-HostTripleWithoutRustc }
    $StageBin = $binFull
}
else {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        Exit-Pack 1 'pack.build' 'msg="cargo not found; install Rust or pass -BinDir"'
    }
    # The compiler cargo uses: $env:RUSTC when set, else rustc with the toolchain selected in the repository
    $rustcExe = $env:RUSTC
    if ([string]::IsNullOrEmpty($rustcExe)) { $rustcExe = 'rustc' }
    Push-Location -LiteralPath $RepoRoot
    try {
        $hostTriple = Get-HostTriple -Lines (& $rustcExe -vV)
        $rustcVersion = ([string](& $rustcExe -V | Select-Object -First 1)).Trim()
    }
    finally {
        Pop-Location
    }
    Write-KLog 'INFO' 'pack.build' ('rustc="{0}" host={1}' -f $rustcVersion, $hostTriple)
    if (-not $Target) { $Target = $hostTriple }
    $targetDir = $env:CARGO_TARGET_DIR
    if ([string]::IsNullOrEmpty($targetDir)) { $targetDir = Join-Path $RepoRoot 'target' }
    $buildArgs = @('build', '--release', '--locked', '-p', 'kunlun-trading-app', '-p', 'kunlun-cli')
    if ($Target -ne $hostTriple) {
        $buildArgs += @('--target', $Target)
        $StageBin = Join-Path $targetDir (Join-Path $Target 'release')
    }
    else {
        $StageBin = Join-Path $targetDir 'release'
    }
}

# ---------------------------------------------------------------- release checks
$platform = ''
$commit = ''
# The release checks run for an update layout and for a neutral package, both of which are published
$releaseChecks = [bool]$layoutFull -or ($Profile -ceq 'none')
if ($layoutFull) {
    $platform = Get-UpdatePlatform $Target
    if (-not $platform) {
        Exit-Pack 2 'pack.args' ('msg="-UpdateLayout serves only Windows (*-windows-*) and macOS (*-apple-darwin) targets" target={0}' -f $Target)
    }
}
if ($releaseChecks) {
    $commit = 'unknown'
    $tagName = 'v' + $Version
    $releaseProblems = @()
    if (-not (Get-Command git -ErrorAction SilentlyContinue)) {
        $releaseProblems += 'git not found, so the tag and the working tree cannot be checked'
    }
    else {
        $head = Invoke-Git @('rev-parse', '--verify', '-q', 'HEAD')
        if ($head.Code -ne 0 -or $head.Lines.Count -eq 0) {
            $releaseProblems += 'the repository has no HEAD commit'
        }
        else {
            $headHash = $head.Lines[0].Trim()
            $commit = (Invoke-Git @('rev-parse', '--short=7', 'HEAD')).Lines[0].Trim()
            $status = Invoke-Git @('status', '--porcelain')
            if ($status.Code -ne 0 -or $status.Lines.Count -gt 0) {
                $commit += '-dirty'
                $releaseProblems += ('the working tree is not clean ({0} entries in git status --porcelain)' -f $status.Lines.Count)
            }
            $tag = Invoke-Git @('rev-parse', '--verify', '-q', ('refs/tags/' + $tagName + '^{commit}'))
            if ($tag.Code -ne 0 -or $tag.Lines.Count -eq 0) {
                $releaseProblems += ('tag {0} does not exist' -f $tagName)
            }
            elseif ($tag.Lines[0].Trim() -cne $headHash) {
                $releaseProblems += ('tag {0} does not point to HEAD' -f $tagName)
            }
        }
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
    $platformShown = $platform
    if (-not $platformShown) { $platformShown = 'none' }
    Write-KLog 'INFO' 'pack.release' ('platform={0} commit={1} problems={2}' -f $platformShown, $commit, $releaseProblems.Count)
}

# ---------------------------------------------------------------- test and build
if ($binFull) {
    Write-KLog 'INFO' 'pack.build' ('mode=bin-dir target={0} bin_dir="{1}"' -f $Target, $binFull)
    if ($layoutFull) {
        Write-KLog 'WARN' 'pack.build' ('msg="the executables keep the commit they were built from; the manifest records the working tree" commit={0}' -f $commit)
    }
}
else {
    Push-Location -LiteralPath $RepoRoot
    $savedCommit = $env:KUNLUN_APP_COMMIT
    $savedRustflags = $env:CARGO_ENCODED_RUSTFLAGS
    try {
        if (-not $SkipTests) {
            Write-KLog 'INFO' 'pack.test' 'packages="kunlun-client kunlun-trading-app"'
            & cargo test --locked -p kunlun-client -p kunlun-trading-app
            if ($LASTEXITCODE -ne 0) { Exit-Pack 1 'pack.test' ('exit={0}' -f $LASTEXITCODE) }
        }
        # The About window shows the commit the build receives; the manifest records the same
        if ($layoutFull) { $env:KUNLUN_APP_COMMIT = $commit }
        Write-KLog 'INFO' 'pack.build' ('mode=cargo target={0}' -f $Target)
        # The executables carry no path of this machine (scripts\lib\remap-paths.ps1); the tests above run without
        $env:CARGO_ENCODED_RUSTFLAGS = Get-KunlunRemapRustflags -RepoRoot $RepoRoot -Target $Target
        & cargo @buildArgs
        if ($LASTEXITCODE -ne 0) { Exit-Pack 1 'pack.build' ('exit={0}' -f $LASTEXITCODE) }
    }
    finally {
        $env:KUNLUN_APP_COMMIT = $savedCommit
        $env:CARGO_ENCODED_RUSTFLAGS = $savedRustflags
        Pop-Location
    }
}

$exeSuffix = ''
if ($Target -like '*windows*') { $exeSuffix = '.exe' }
$inputCode = 1
if ($binFull) { $inputCode = 2 }
foreach ($b in $Executables) {
    $src = Join-Path $StageBin ($b + $exeSuffix)
    if (-not (Test-Path -LiteralPath $src -PathType Leaf)) {
        Exit-Pack $inputCode 'pack.assemble' ('msg="executable not found" path="{0}"' -f $src)
    }
}

# -BinDir names a version directory: the package takes exactly the executables its manifest lists
if ($null -ne $binManifest) {
    $mVersion = [string](Get-JsonProp $binManifest 'version')
    if ($mVersion -cne $Version) {
        Exit-Pack 2 'pack.args' ('msg="-BinDir is a version directory of {0}, the repository is at {1}; check out the tag of that version" bin_dir="{2}"' -f $mVersion, $Version, $binFull)
    }
    $mFiles = @(Get-JsonProp $binManifest 'files')
    foreach ($b in $Executables) {
        $name = $b + $exeSuffix
        $entry = @($mFiles | Where-Object { $null -ne $_ -and [string](Get-JsonProp $_ 'path') -ceq $name })
        $path = Join-Path $StageBin $name
        if ($entry.Count -ne 1 -or [long](Get-JsonProp $entry[0] 'size') -ne (Get-Item -LiteralPath $path).Length -or
            [string](Get-JsonProp $entry[0] 'sha256') -cne (Get-Sha256 $path)) {
            Exit-Pack 2 'pack.args' ('msg="{0} of -BinDir differs from its update-manifest.json (or is not listed); the version directory was changed" path="{1}"' -f $name, $path)
        }
    }
    $signed = 'no'
    if (Test-Path -LiteralPath (Join-Path $binFull $SignatureName) -PathType Leaf) { $signed = 'yes' }
    Write-KLog 'INFO' 'pack.build' ('bin_dir.version={0} commit={1} signed={2} executables=match' -f $mVersion, [string](Get-JsonProp $binManifest 'commit'), $signed)
    $binConn = Join-Path $binFull 'connection.env'
    if ($Profile -cne 'none' -and (Test-Path -LiteralPath $binConn -PathType Leaf) -and (Get-Sha256 $binConn) -cne $conn.Sha256) {
        Write-KLog 'WARN' 'pack.connection' ('msg="the connection.env of -BinDir differs from the one packaged now; updated installations and this package then connect differently until the next update" bin_dir="{0}" file="{1}"' -f $binConn, $connFile)
    }
}

# The version must match in any case; the update keys only with -AllowUntagged may be missing
if ($releaseChecks) {
    $appExe = Join-Path $StageBin ('kunlun-trading-app' + $exeSuffix)
    $probe = Invoke-Probe -Path $appExe -Argument '--version'
    $expected = 'kunlun-trading-app ' + $Version
    if ($probe.Code -eq -1) {
        Stop-ReleaseCheck $inputCode ('the version and update keys of the App are not checked: {0}' -f $probe.Problem)
    }
    elseif ($probe.Code -ne 0 -or $probe.Lines.Count -eq 0 -or $probe.Lines[0].Trim() -cne $expected) {
        $found = ''
        if ($probe.Lines.Count -gt 0) { $found = $probe.Lines[0].Trim() }
        Exit-Pack $inputCode 'pack.release' ('msg="kunlun-trading-app --version does not print {0}" found="{1}" exit={2} path="{3}"' -f $expected, $found, $probe.Code, $appExe)
    }
    else {
        Write-KLog 'INFO' 'pack.release' ('app_version={0}' -f $Version)
        $probe = Invoke-Probe -Path $appExe -Argument '--update-keys'
        $keyCount = @($probe.Lines | Where-Object { $_.Trim() -ne '' }).Count
        if ($probe.Code -ne 0 -or $keyCount -eq 0) {
            Stop-ReleaseCheck $inputCode 'the App carries no update public key (kunlun-trading-app --update-keys prints nothing); put update.pub into apps\kunlun-trading-app\update-keys and rebuild'
        }
        else {
            Write-KLog 'INFO' 'pack.release' ('update_keys={0}' -f $keyCount)
        }
    }
}

# ---------------------------------------------------------------- assemble
$pkgName = 'kunlun-trading-app-{0}-{1}' -f $Version, $Target
$kind = 'app'
if ($Profile -ceq 'none') { $kind = 'neutral' }
if ($Account) {
    $pkgName = '{0}-{1}' -f $pkgName, $Account
    $kind = 'account'
}
if ($Profile -ceq 'dev') { $pkgName += '-dev' }
if ($exeSuffix -eq '.exe') { $archiveName = $pkgName + '.zip' } else { $archiveName = $pkgName + '.tar.gz' }
$pkgDir = Join-Path $outFull $pkgName
$archive = Join-Path $outFull $archiveName
$versionDir = ''
if ($layoutFull) {
    $versionDir = Join-Path (Join-Path $layoutFull $platform) $Version
    if ((Test-PathInside $versionDir $pkgDir) -or (Test-PathInside $pkgDir $versionDir)) {
        Exit-Pack 2 'pack.args' ('msg="-UpdateLayout must lie outside the package directory and the other way round" pkg="{0}" layout="{1}"' -f $pkgDir, $versionDir)
    }
}
if ($binFull -and ((Test-PathInside $binFull $pkgDir) -or (Test-PathInside $pkgDir $binFull))) {
    Exit-Pack 2 'pack.args' ('msg="-BinDir must lie outside the package directory and the other way round" pkg="{0}" bin_dir="{1}"' -f $pkgDir, $binFull)
}
New-Item -ItemType Directory -Force -Path $outFull | Out-Null
$script:CleanupPaths = @($pkgDir, $archive)
$pemKey = New-Object System.Text.RegularExpressions.Regex -ArgumentList '-----BEGIN [A-Z0-9 ]*PRIVATE KEY'

try {
    Write-KLog 'INFO' 'pack.assemble' ('kind={0} profile={1} pkg="{2}"' -f $kind, $Profile, $pkgDir)
    if (Test-Path -LiteralPath $pkgDir) { Remove-Item -LiteralPath $pkgDir -Recurse -Force }
    if (Test-Path -LiteralPath $archive) { Remove-Item -LiteralPath $archive -Force }
    New-Item -ItemType Directory -Force -Path $pkgDir | Out-Null

    $exePaths = @()
    foreach ($b in $Executables) {
        $dst = Join-Path $pkgDir ($b + $exeSuffix)
        Copy-Item -LiteralPath (Join-Path $StageBin ($b + $exeSuffix)) -Destination $dst
        $exePaths += $dst
    }
    foreach ($f in $PackageFiles) {
        $dst = Join-Path $pkgDir $f[1]
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $dst) | Out-Null
        Copy-Item -LiteralPath (Join-Path $RepoRoot $f[0]) -Destination $dst
    }
    # License texts of the crates in the executables
    $pkgLicenses = Join-Path $pkgDir 'licenses'
    New-Item -ItemType Directory -Force -Path $pkgLicenses | Out-Null
    if ($licensesFile) {
        Copy-Item -LiteralPath $licensesFile -Destination (Join-Path $pkgLicenses 'THIRD_PARTY_LICENSES.html')
        Write-KLog 'INFO' 'pack.licenses' ('source="{0}"' -f (Get-ShownPath $licensesFile))
    }
    else {
        & (Join-Path $PSScriptRoot 'third-party-licenses.ps1') -OutDir $pkgLicenses
        if ($LASTEXITCODE -ne 0) { Exit-Pack 1 'pack.licenses' 'msg="THIRD_PARTY_LICENSES.html could not be generated"' }
    }
    if ($Profile -ceq 'none') {
        # The user replaces this template as a whole by the connection.env of the operator
        Copy-Item -LiteralPath (Join-Path $RepoRoot 'configs/app-connection/connection.env.example') -Destination (Join-Path $pkgDir 'connection.env.example')
    }
    else {
        # The connection belongs to the App: listed in the manifest and replaced by every update
        [System.IO.File]::WriteAllBytes((Join-Path $pkgDir 'connection.env'), $connBytes)
    }

    # Every file except the executables is text; normalize it to LF
    $converted = 0
    foreach ($rel in (Get-RelativeFiles $pkgDir)) {
        $path = Join-Path $pkgDir $rel
        if ($exePaths -contains $path) { continue }
        $text = $Latin1.GetString([System.IO.File]::ReadAllBytes($path))
        if ($text.Contains("`r`n")) {
            [System.IO.File]::WriteAllBytes($path, $Latin1.GetBytes($text.Replace("`r`n", "`n")))
            $converted++
        }
    }
    Write-KLog 'INFO' 'pack.assemble' ('lf_converted={0}' -f $converted)

    # ------------------------------------------------------------ private-key scan
    $hits = @()
    foreach ($rel in (Get-RelativeFiles $pkgDir)) {
        $path = Join-Path $pkgDir $rel
        $text = $Latin1.GetString([System.IO.File]::ReadAllBytes($path))
        if ($exePaths -contains $path) { $found = $pemKey.IsMatch($text) } else { $found = $text.Contains('PRIVATE KEY') }
        if ($found) { $hits += $rel }
    }
    if ($hits.Count -gt 0) {
        Exit-Pack 1 'pack.scan' ('msg="private key material found; output removed" files="{0}"' -f ($hits -join ','))
    }
    Write-KLog 'INFO' 'pack.scan' 'private_key=none'

    # ------------------------------------------------------------ checksums
    # The protected paths (.env, ca.pem, certs\*.pem) are left out, so the version directory and the
    # package handed out carry the same SHA256SUMS
    $sumLines = @()
    foreach ($rel in (Get-RelativeFiles $pkgDir)) {
        if ($rel -ceq 'SHA256SUMS' -or (Test-ProtectedPath $rel)) { continue }
        $sumLines += ('{0}  {1}' -f (Get-Sha256 (Join-Path $pkgDir $rel)), $rel)
    }
    Write-LfText -Path (Join-Path $pkgDir 'SHA256SUMS') -Lines $sumLines

    # ------------------------------------------------------------ update layout
    if ($layoutFull) {
        $manifestTargets = @($Target)
        if ($Target -ceq $UniversalTarget) { $manifestTargets = $UniversalTriples }
        Write-UpdateManifest -PkgDir $pkgDir -Info @{
            Version     = $Version
            Platform    = $platform
            Targets     = $manifestTargets
            Commit      = $commit
            Entry       = 'kunlun-trading-app' + $exeSuffix
            Executables = @($Executables | ForEach-Object { $_ + $exeSuffix })
            Notes       = $notes
            Rustc       = $rustcVersion
            BuildHost   = $hostTriple
        }
        # Copied under a name kunlun-system ignores, then renamed, so no half-copied version is ever visible
        $platformDir = Split-Path -Parent $versionDir
        $incomingDir = Join-Path $platformDir ('.incoming-' + $Version)
        New-Item -ItemType Directory -Force -Path $platformDir | Out-Null
        if (Test-Path -LiteralPath $incomingDir) { Remove-Item -LiteralPath $incomingDir -Recurse -Force }
        $script:CleanupPaths += $incomingDir
        Copy-Item -LiteralPath $pkgDir -Destination $incomingDir -Recurse -Force
        if (Test-Path -LiteralPath $versionDir) { Remove-Item -LiteralPath $versionDir -Recurse -Force }
        Move-Item -LiteralPath $incomingDir -Destination $versionDir
        $script:CleanupPaths += $versionDir
        # Updates never deliver a CA certificate or personal settings
        $forbidden = Get-ForbiddenUpdateFiles $versionDir
        if ($forbidden.Count -gt 0) {
            Exit-Pack 1 'pack.layout' ('msg="the version directory holds a .pem or .env file; output removed" files="{0}"' -f ($forbidden -join ','))
        }
        Write-KLog 'INFO' 'pack.layout' ('platform={0} version={1} signed=no pem=none dir="{2}"' -f $platform, $Version, $versionDir)
    }

    # ------------------------------------------------------------ CA and personal settings
    # Only the package handed out gets them, after the version directory was copied
    New-Item -ItemType Directory -Force -Path (Join-Path $pkgDir 'certs') | Out-Null
    if ($Profile -cne 'none') {
        $caText = $Latin1.GetString($caBytes)
        [System.IO.File]::WriteAllBytes((Join-Path $pkgDir 'certs\ca.pem'), $Latin1.GetBytes($caText.Replace("`r`n", "`n")))
    }
    $envLines = @()
    if ($Account) { $envLines += 'KUNLUN_ACCOUNT=' + $Account }
    if ($Password) { $envLines += 'KUNLUN_PASSWORD=' + (ConvertTo-EnvQuoted $Password) }
    if ($Lang) { $envLines += 'KUNLUN_GUI_LANG=' + $Lang }
    if ($Tz) { $envLines += 'KUNLUN_GUI_TZ=' + $Tz }
    if ($envLines.Count -gt 0) {
        $header = @('# kunlun-trading-app settings prepared by pack-client; README.md explains every key.',
            '# The connection to the server comes from connection.env, not from this file.')
        if ($Password) {
            $header += '# KUNLUN_PASSWORD is the login password in plain text: anyone who can read this file can log in.'
        }
        else {
            $header += '# The password is not stored here: the App asks for it at login.'
        }
        Write-LfText -Path (Join-Path $pkgDir '.env') -Lines ($header + $envLines)
        Write-KLog 'INFO' 'pack.assemble' ('prefill="{0}"' -f (($envLines | ForEach-Object { $_.Split('=')[0] }) -join ','))
        if ($Password) {
            Write-KLog 'WARN' 'pack.assemble' ('msg=".env holds the password of {0} in plain text; keep the package to yourself"' -f $Account)
        }
        if ($Password -and $Password.Contains('PRIVATE KEY')) {
            Exit-Pack 1 'pack.scan' 'msg="the .env holds the text PRIVATE KEY; output removed"'
        }
    }

    # ------------------------------------------------------------ archive
    if (-not $NoArchive) {
        if ($exeSuffix -eq '.exe') {
            # Entries are written one by one so that names use '/' (ZipFile.CreateFromDirectory on
            # .NET Framework writes '\', which other platforms' tools treat as part of the file name)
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
        }
        else {
            if (-not (Get-Command tar -ErrorAction SilentlyContinue)) {
                Exit-Pack 1 'pack.archive' 'msg="tar not found; rerun with -NoArchive"'
            }
            # A tar created on Windows has no executable modes; README.md tells Linux users to chmod +x
            & tar -czf $archive -C $outFull $pkgName
            if ($LASTEXITCODE -ne 0) { Exit-Pack 1 'pack.archive' 'msg="tar failed"' }
        }
        Write-KLog 'INFO' 'pack.archive' ('archive="{0}"' -f $archive)
    }

    # A neutral package leaves only its archive in <OutDir>: the package directory is removed, and no
    # <OutDir>\SHA256SUMS is written (the publisher checksums all archives together)
    if ($Profile -ceq 'none' -and -not $NoArchive) { Remove-Item -LiteralPath $pkgDir -Recurse -Force }

    # <OutDir>\SHA256SUMS keeps one line per archive; this run replaces or removes its own line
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
        if ($byName.Count -gt 0) {
            $names = [string[]]@($byName.Keys)
            [Array]::Sort($names, [StringComparer]::Ordinal)
            Write-LfText -Path $sumsPath -Lines @($names | ForEach-Object { $byName[$_] })
        }
        elseif (Test-Path -LiteralPath $sumsPath) {
            Remove-Item -LiteralPath $sumsPath -Force
        }
    }
}
catch {
    Exit-Pack 1 'pack.assemble' ('msg="{0}"' -f $_.Exception.Message)
}

if ($Profile -ceq 'none') {
    Write-KLog 'INFO' 'pack.connection' 'profile=none connection=none ca=none template=connection.env.example'
}
else {
    $backupShown = $conn.BackupPorts
    if (-not $backupShown) { $backupShown = 'default' }
    $layoutShown = 'none'
    if ($layoutFull) { $layoutShown = $versionDir }
    Write-KLog 'INFO' 'pack.connection' ('profile={0} file="{1}" sha256={2} addr={3} backup_ports={4}' -f $Profile, (Get-ShownPath $connFile), $conn.Sha256, $conn.Addr, $backupShown)
    Write-KLog 'INFO' 'pack.ca' ('{0} source={1} packaged=certs/ca.pem' -f $caCheck.Summary, $caSource.Origin)
    Write-KLog 'INFO' 'pack.ca' ('ca.in_update_layout=no update_layout="{0}"' -f $layoutShown)
}
Write-KLog 'INFO' 'pack.done' ('version={0} target={1} kind={2} profile={3} dir="{4}"' -f $Version, $Target, $kind, $Profile, $pkgDir)
if ($layoutFull) {
    Write-KLog 'INFO' 'pack.next' ('msg="sign it on Windows, then verify it, before it goes to an update root" sign="kunlun-secret sign-update {0}" verify="kunlun-secret verify-update --pub <update.pub> {0}"' -f $versionDir)
}
