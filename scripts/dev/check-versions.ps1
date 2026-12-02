<#
.SYNOPSIS
    Checks that every version number of the repository equals [workspace.package] version (Windows PowerShell 5.1+).

.DESCRIPTION
    The repository has one version: [workspace.package] version in the root Cargo.toml. Every crate listed in
    [workspace] members must inherit it (version.workspace = true) or repeat it. The manager-app's Tauri shell is a
    workspace of its own and repeats it in three places, which must be equal to it:
      apps\kunlun-manager-app\src-tauri\Cargo.toml        [package] version
      apps\kunlun-manager-app\src-tauri\tauri.conf.json   top-level "version"
      apps\kunlun-manager-app\package.json                top-level "version"
    Protocol and format versions (protocol_version and the like) are not software versions and are not checked.

    pack-client.ps1, pack-manager.ps1 and pack-client.sh (through check-versions.sh) run this check before they
    build.

    Exit codes: 0 every version is equal; 1 a version differs or cannot be read; 2 invalid arguments.

.PARAMETER Help
    Shows this help (also -h or --help).

.PARAMETER ExtraArgs
    Receives --help; any other unrecognized argument stops the script with exit code 2.

.EXAMPLE
    .\scripts\dev\check-versions.ps1
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [Alias('h')][switch]$Help,
    [Parameter(ValueFromRemainingArguments = $true, DontShow = $true)][string[]]$ExtraArgs
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
. (Join-Path $RepoRoot 'scripts\lib\klog.ps1')

$Utf8 = New-Object System.Text.UTF8Encoding -ArgumentList $false

# Version in table $Table of a TOML file: the value of version = "x", the word workspace for
# version.workspace = true, $null when the table has no version
function Get-TomlVersion {
    param([string]$Path, [string]$Table)
    $inTable = $false
    foreach ($line in [System.IO.File]::ReadAllLines($Path, $Utf8)) {
        if ($line -match '^\s*\[([^\]]*)\]\s*(#.*)?$') {
            $inTable = ($Matches[1] -ceq $Table)
            continue
        }
        if (-not $inTable) { continue }
        if ($line -match '^\s*version\.workspace\s*=\s*true') { return 'workspace' }
        if ($line -match '^\s*version\s*=\s*"([^"]*)"') { return $Matches[1] }
    }
    return $null
}

# String value of the top-level "version" key of a JSON file; $null when there is none
function Get-JsonVersion {
    param([string]$Path)
    $doc = [System.IO.File]::ReadAllText($Path, $Utf8) | ConvertFrom-Json
    $prop = $doc.PSObject.Properties['version']
    if ($null -eq $prop -or $prop.Value -isnot [string]) { return $null }
    return $prop.Value
}

# Paths in the members array of the root Cargo.toml
function Get-WorkspaceMembers {
    param([string]$Path)
    $text = [System.IO.File]::ReadAllText($Path, $Utf8)
    $block = [regex]::Match($text, '(?ms)^\s*members\s*=\s*\[(.*?)\]')
    if (-not $block.Success) { return , @() }
    $body = [regex]::Replace($block.Groups[1].Value, '(?m)#.*$', '')
    $names = @([regex]::Matches($body, '"([^"]*)"') | ForEach-Object { $_.Groups[1].Value })
    return , $names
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
    Write-KLog 'ERROR' 'check.args' ('msg="unknown argument: {0}; see -Help"' -f ($unknown -join ' '))
    exit 2
}

# ---------------------------------------------------------------- check
$rootToml = Join-Path $RepoRoot 'Cargo.toml'
$wsVersion = Get-TomlVersion -Path $rootToml -Table 'workspace.package'
if ([string]::IsNullOrEmpty($wsVersion) -or $wsVersion -ceq 'workspace') {
    Write-KLog 'ERROR' 'check.versions' 'msg="cannot read [workspace.package] version from Cargo.toml"'
    exit 1
}

$script:Bad = $false
$script:Checked = 0

# Compares the version found in a file with the workspace version
function Test-Version {
    param([string]$File, [string]$Found)
    $script:Checked++
    if ($Found -cne $wsVersion) {
        Write-KLog 'ERROR' 'check.versions' ('msg="version differs from [workspace.package] version" file="{0}" found="{1}" expected={2}' -f $File, $Found, $wsVersion)
        $script:Bad = $true
    }
}

$members = Get-WorkspaceMembers -Path $rootToml
if ($members.Count -eq 0) {
    Write-KLog 'ERROR' 'check.versions' 'msg="cannot read [workspace] members from Cargo.toml"'
    exit 1
}
foreach ($member in $members) {
    $manifest = '{0}/Cargo.toml' -f $member
    $path = Join-Path $RepoRoot $manifest
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        Test-Version -File $manifest -Found 'missing file'
        continue
    }
    $found = Get-TomlVersion -Path $path -Table 'package'
    if ($found -ceq 'workspace') { $found = $wsVersion }
    Test-Version -File $manifest -Found ([string]$found)
}

$managerApp = 'apps/kunlun-manager-app'
foreach ($file in @("$managerApp/src-tauri/Cargo.toml", "$managerApp/src-tauri/tauri.conf.json", "$managerApp/package.json")) {
    $path = Join-Path $RepoRoot $file
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        Test-Version -File $file -Found 'missing file'
        continue
    }
    if ($file.EndsWith('.toml')) { $found = Get-TomlVersion -Path $path -Table 'package' } else { $found = Get-JsonVersion -Path $path }
    Test-Version -File $file -Found ([string]$found)
}

if ($script:Bad) {
    Write-KLog 'ERROR' 'check.versions' ('msg="set every version to the [workspace.package] version of Cargo.toml" expected={0}' -f $wsVersion)
    exit 1
}
Write-KLog 'INFO' 'check.versions' ('version={0} files={1}' -f $wsVersion, $script:Checked)
exit 0
