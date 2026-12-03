<#
.SYNOPSIS
    Prints the body of one version's section of CHANGELOG.md (Windows PowerShell 5.1+).

.DESCRIPTION
    The section starts after the heading "## [X.Y.Z] - YYYY-MM-DD" and ends before the next "## " heading (or at the
    end of the file). The heading itself is not printed, and blank lines at the start and at the end of the body
    are left out. The version is compared as plain text. The release workflow puts this text first in the release
    notes.

    Exit codes: 0 the section was printed; 1 the file cannot be read, or has no section (or an empty one) for the
    version; 2 invalid arguments.

.PARAMETER Version
    The version, for example 0.1.0.

.PARAMETER File
    Changelog to read (default: CHANGELOG.md in the repository root).

.EXAMPLE
    .\scripts\dev\changelog-section.ps1 0.1.0
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [Parameter(Position = 0)][string]$Version = '',
    [string]$File = '',
    [Alias('h')][switch]$Help,
    [Parameter(ValueFromRemainingArguments = $true, DontShow = $true)][string[]]$ExtraArgs
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

if ($Help -or ($ExtraArgs -contains '--help')) {
    Get-Help $PSCommandPath -Full
    exit 0
}
if ($ExtraArgs -and $ExtraArgs.Count -gt 0) {
    [Console]::Error.WriteLine('changelog-section: unexpected argument ' + $ExtraArgs[0])
    exit 2
}
if (-not $Version) {
    [Console]::Error.WriteLine('usage: changelog-section.ps1 <X.Y.Z> [-File <path>]')
    exit 2
}

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
if (-not $File) { $File = Join-Path $RepoRoot 'CHANGELOG.md' }
if (-not (Test-Path -LiteralPath $File -PathType Leaf)) {
    [Console]::Error.WriteLine("changelog-section: cannot read $File")
    exit 1
}

$Utf8 = New-Object System.Text.UTF8Encoding -ArgumentList $false
$heading = "## [$Version]"
$body = New-Object System.Collections.Generic.List[string]
$found = $false
foreach ($line in [System.IO.File]::ReadAllLines($File, $Utf8)) {
    if ($found) {
        if ($line.StartsWith('## ')) { break }
        $body.Add($line)
    }
    elseif ($line.StartsWith($heading, [System.StringComparison]::Ordinal) -and
        ($line.Length -eq $heading.Length -or $line[$heading.Length] -eq ' ')) {
        $found = $true
    }
}

$start = 0
while ($start -lt $body.Count -and $body[$start].Trim() -eq '') { $start++ }
$end = $body.Count - 1
while ($end -ge $start -and $body[$end].Trim() -eq '') { $end-- }
if (-not $found -or $end -lt $start) {
    [Console]::Error.WriteLine("changelog-section: $File has no section for $Version (expected a heading '## [$Version] - YYYY-MM-DD')")
    exit 1
}
for ($i = $start; $i -le $end; $i++) { [Console]::Out.WriteLine($body[$i]) }
exit 0
