<#
.SYNOPSIS
    Builds the connection pack: the two files that connect the Apps of a public download to one operator's gateway (Windows PowerShell 5.1+).

.DESCRIPTION
    Output:
      <OutDir>\kunlun-connection-pack-<yyyymmdd>.zip      <yyyymmdd> is the UTC date
        connection.env           the connection file (gateway address, backup ports, where the CA is); the same
                                 bytes as the connection.env of every update directory of the release profile
        certs/ca.pem             the gateway CA certificate (with -AdditionalCa: both files, in this order)
        README-first-steps.txt   where the two files go for each App and system, how to check the CA file by
                                 phone, and that account and password come separately (English and Simplified
                                 Chinese; from configs\app-connection\README-first-steps.txt)
        CONNECTION-SHA256.txt    SHA-256 of connection.env and certs/ca.pem, in the format of sha256sum
    The pack does not depend on an App version: it is made again only when the address or the CA changes. An
    earlier pack of the same date is replaced. The files sit at the root of the archive, so unpacking it into the
    folder of an App puts them in place.

    Inputs: the connection file is -ConnectionFile, else configs\app-connection\release.env (git-ignored; its
    template is release.env.example). The CA is -Ca, else $env:KUNLUN_RELEASE_CA, else ReleaseCa of
    scripts\dev\release.local.ps1, else kunlun-ca\ca.pem in the user's home directory. Both go through the checks
    of app-connection.ps1 before anything is written (exit code 2): the connection file has a valid
    KUNLUN_GATEWAY_ADDR and a KUNLUN_TLS_CA that lists certs/ca.pem, and its public gateway address is not in a
    file git tracks; the CA file exists, holds only CA certificates and no private key, has at least one
    certificate valid now and ends at least 30 days from now (-AllowExpiringCa accepts fewer). With -AdditionalCa
    the second file is appended to the first (for the time a new CA replaces an old one) and the checks run on
    the merged file. The log names the subject, the end of validity, the days left and the SHA-256 fingerprints
    of the certificates, and the last line prints the SHA-256 of the CA file as the pack holds it: read its first
    and last 8 characters to the user by phone.

    The pack carries the real gateway address: the default -OutDir dist\connection-pack lies in dist\, which git
    ignores. Hand it to the user through a private channel, never through GitHub.

.PARAMETER OutDir
    Output directory (default: dist\connection-pack in the repository root).

.PARAMETER ConnectionFile
    Connection file to pack (default: configs\app-connection\release.env).

.PARAMETER Ca
    Gateway CA certificate (PEM) (default: $env:KUNLUN_RELEASE_CA, else ReleaseCa of scripts\dev\release.local.ps1,
    else kunlun-ca\ca.pem in the user's home directory).

.PARAMETER AdditionalCa
    A second CA certificate (PEM) to append to the first one.

.PARAMETER AllowExpiringCa
    Accepts a CA with fewer than 30 days left (a warning instead of a refusal).

.PARAMETER Help
    Shows this help (also -h or --help).

.EXAMPLE
    .\scripts\dev\make-connection-pack.ps1

.EXAMPLE
    .\scripts\dev\make-connection-pack.ps1 -ConnectionFile <dir>\release.env -Ca <ca-dir>\ca.pem -AdditionalCa <ca-dir>\ca-old.pem

    Exit codes: 0 success; 1 packaging failure; 2 invalid options or inputs (nothing is written).
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string]$OutDir = '',
    [string]$ConnectionFile = '',
    [string]$Ca = '',
    [string]$AdditionalCa = '',
    [switch]$AllowExpiringCa,
    [Alias('h')][switch]$Help,
    [Parameter(ValueFromRemainingArguments = $true, DontShow = $true)][string[]]$ExtraArgs
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
. (Join-Path $RepoRoot 'scripts\lib\klog.ps1')
. (Join-Path $PSScriptRoot 'app-connection.ps1')

$ReadmeSource = Join-Path $RepoRoot 'configs\app-connection\README-first-steps.txt'
$Utf8NoBom = New-Object System.Text.UTF8Encoding -ArgumentList $false
# Latin-1 maps every byte to one char, so CRLF rewrites keep UTF-8 content intact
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

function Get-Sha256 {
    param([string]$Path)
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

# The bytes of a text file with LF line ends
function Get-LfBytes {
    param([string]$Path)
    return $Latin1.GetBytes($Latin1.GetString([System.IO.File]::ReadAllBytes($Path)).Replace("`r`n", "`n"))
}

# The non-blank lines of a PEM file, as LF text ending in a line end
function Get-PemLfText {
    param([string]$Path)
    $lines = @($Latin1.GetString([System.IO.File]::ReadAllBytes($Path)).Replace("`r`n", "`n").Split("`n") | Where-Object { $_.Trim() -ne '' })
    return (($lines -join "`n") + "`n")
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

if ([string]::IsNullOrEmpty($OutDir)) { $OutDir = Join-Path $RepoRoot 'dist\connection-pack' }
$outFull = Resolve-UserPath $OutDir
if (-not (Test-Path -LiteralPath $ReadmeSource -PathType Leaf)) {
    Exit-Pack 1 'pack.args' ('msg="package source missing" path="{0}"' -f $ReadmeSource)
}

# ---------------------------------------------------------------- inputs
if ($ConnectionFile) { $connFile = Resolve-UserPath $ConnectionFile }
else { $connFile = Get-AppConnectionProfilePath -RepoRoot $RepoRoot -ProfileName 'release' }
$conn = Test-AppConnectionFile -Path $connFile -RequireCertsCa
if (-not $conn.Ok) { Exit-Pack 2 'pack.connection' ('msg="{0}" file="{1}"' -f $conn.Problem, $connFile) }
foreach ($w in $conn.Warnings) { Write-KLog 'WARN' 'pack.connection' ('msg="{0}" file="{1}"' -f $w, $connFile) }
$guard = Test-AppConnectionTrackedPublicAddress -Path $connFile -HostName $conn.HostName
if ($guard.Problem) { Exit-Pack 2 'pack.connection' ('msg="{0}" file="{1}"' -f $guard.Problem, $connFile) }
if ($guard.Warning) { Write-KLog 'WARN' 'pack.connection' ('msg="{0}"' -f $guard.Warning) }

$caSource = Resolve-AppConnectionCaSource -RepoRoot $RepoRoot -ProfileName 'release' -Ca $Ca
$stage = Join-Path ([System.IO.Path]::GetTempPath()) ('kunlun-connection-pack-' + [Guid]::NewGuid().ToString('N'))
$script:CleanupPaths = @($stage)
New-Item -ItemType Directory -Force -Path $stage | Out-Null
$caCheckPath = $caSource.Path
$caText = $null
if ($AdditionalCa) {
    $addFull = Resolve-UserPath $AdditionalCa
    foreach ($f in @($caSource.Path, $addFull)) {
        if (-not (Test-Path -LiteralPath $f -PathType Leaf)) {
            Exit-Pack 2 'pack.ca' ('msg="CA certificate not found" path="{0}"' -f $f)
        }
    }
    $caText = (Get-PemLfText $caSource.Path) + (Get-PemLfText $addFull)
    $caCheckPath = Join-Path $stage 'merged-ca.pem'
    [System.IO.File]::WriteAllBytes($caCheckPath, $Latin1.GetBytes($caText))
}
$caCheck = Test-AppConnectionCa -Path $caCheckPath -ProfileName 'release' -AllowExpiringCa:$AllowExpiringCa
if (-not $caCheck.Ok) {
    $msg = $caCheck.Problem
    if ($caSource.Origin -ne 'argument' -and -not (Test-Path -LiteralPath $caSource.Path)) {
        $msg += '; pass -Ca <ca.pem> or set ReleaseCa in scripts\dev\release.local.ps1'
    }
    Exit-Pack 2 'pack.ca' ('msg="{0}" path="{1}" source={2}' -f $msg, $caSource.Path, $caSource.Origin)
}
foreach ($w in $caCheck.Warnings) { Write-KLog 'WARN' 'pack.ca' ('msg="{0}"' -f $w) }
if ($null -eq $caText) { $caBytes = Get-LfBytes $caSource.Path } else { $caBytes = $Latin1.GetBytes($caText) }

# ---------------------------------------------------------------- assemble
$packDate = [DateTime]::UtcNow.ToString('yyyyMMdd', [Globalization.CultureInfo]::InvariantCulture)
$packBase = 'kunlun-connection-pack-' + $packDate
$archive = Join-Path $outFull ($packBase + '.zip')
$otherArchive = Join-Path $outFull ($packBase + '.tar.gz')
$script:CleanupPaths = @($stage)

try {
    $pack = Join-Path $stage 'pack'
    New-Item -ItemType Directory -Force -Path (Join-Path $pack 'certs') | Out-Null
    # LF line ends, as the connection.env of an update directory has them
    [System.IO.File]::WriteAllBytes((Join-Path $pack 'connection.env'), (Get-LfBytes $connFile))
    [System.IO.File]::WriteAllBytes((Join-Path $pack 'certs\ca.pem'), $caBytes)
    [System.IO.File]::WriteAllBytes((Join-Path $pack 'README-first-steps.txt'), (Get-LfBytes $ReadmeSource))
    $connSha = Get-Sha256 (Join-Path $pack 'connection.env')
    $caSha = Get-Sha256 (Join-Path $pack 'certs\ca.pem')
    [System.IO.File]::WriteAllText((Join-Path $pack 'CONNECTION-SHA256.txt'),
        ("{0}  connection.env`n{1}  certs/ca.pem`n" -f $connSha, $caSha), $Utf8NoBom)

    # ------------------------------------------------------------ archive
    New-Item -ItemType Directory -Force -Path $outFull | Out-Null
    foreach ($p in @($archive, $otherArchive)) {
        if (Test-Path -LiteralPath $p) { Remove-Item -LiteralPath $p -Force }
    }
    $script:CleanupPaths = @($stage, $archive)
    # Entries are written one by one so that names use '/' (ZipFile.CreateFromDirectory on .NET Framework
    # writes '\', which other platforms' tools treat as part of the file name)
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $stream = [System.IO.File]::Open($archive, [System.IO.FileMode]::CreateNew)
    try {
        $zip = New-Object System.IO.Compression.ZipArchive -ArgumentList $stream, ([System.IO.Compression.ZipArchiveMode]::Create)
        try {
            foreach ($rel in @('connection.env', 'certs/ca.pem', 'README-first-steps.txt', 'CONNECTION-SHA256.txt')) {
                $null = [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip,
                    (Join-Path $pack $rel.Replace('/', '\')), $rel, [System.IO.Compression.CompressionLevel]::Optimal)
            }
        }
        finally { $zip.Dispose() }
    }
    finally { $stream.Dispose() }
    Write-KLog 'INFO' 'pack.archive' ('archive="{0}"' -f $archive)
}
catch {
    Exit-Pack 1 'pack.assemble' ('msg="{0}"' -f $_.Exception.Message)
}

Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
$backupShown = $conn.BackupPorts
if (-not $backupShown) { $backupShown = 'default' }
$summary = $caCheck.Summary.Replace($caCheckPath, $caSource.Path)
Write-KLog 'INFO' 'pack.connection' ('file="{0}" sha256={1} addr={2} backup_ports={3}' -f (Get-ShownPath $connFile), $connSha, $conn.Addr, $backupShown)
Write-KLog 'INFO' 'pack.ca' ('{0} source={1} file_sha256={2}' -f $summary, $caSource.Origin, $caSha)
Write-KLog 'INFO' 'pack.done' ('pack="{0}"' -f $archive)
Write-Host ''
Write-Host 'SHA-256 of certs/ca.pem (confirm it with the user by phone, first 8 and last 8 characters):'
Write-Host $caSha
