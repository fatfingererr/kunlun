# remap-paths: compiler flags that keep the paths of the build machine out of release binaries (Windows
# PowerShell 5.1+). Panic messages, file!() and debug information then name neutral prefixes:
#   the user's home directory (with the cargo registry under it)   ~
#   CARGO_HOME, when it is set                                      ~\.cargo
#   the repository                                                  kunlun
#   CARGO_TARGET_DIR, when it is set                                kunlun\target
# rustc applies the last matching --remap-path-prefix, so the more specific prefixes come later. On a
# *-windows-msvc target the executable also names its PDB file without a directory (/PDBALTPATH:%_PDB%).
#
# Dot-source it; it only defines functions and does nothing when it is loaded. A release build runs cargo with
# CARGO_ENCODED_RUSTFLAGS set to Get-KunlunRemapRustflags and restores the variable afterwards:
#   $saved = $env:CARGO_ENCODED_RUSTFLAGS
#   try { $env:CARGO_ENCODED_RUSTFLAGS = Get-KunlunRemapRustflags -RepoRoot $RepoRoot -Target $Target; & cargo ... }
#   finally { $env:CARGO_ENCODED_RUSTFLAGS = $saved }
# The caller's own flags stay first: CARGO_ENCODED_RUSTFLAGS when it is set, else RUSTFLAGS split on whitespace
# (cargo reads only one of the two, CARGO_ENCODED_RUSTFLAGS first).

# The flags the caller already set, one per item
function Get-KunlunCallerRustflags {
    if (-not [string]::IsNullOrEmpty($env:CARGO_ENCODED_RUSTFLAGS)) {
        return , @($env:CARGO_ENCODED_RUSTFLAGS.Split([char]0x1f) | Where-Object { $_ -ne '' })
    }
    if (-not [string]::IsNullOrEmpty($env:RUSTFLAGS)) {
        return , @($env:RUSTFLAGS.Split([char[]]@(' ', "`t", "`r", "`n"), [System.StringSplitOptions]::RemoveEmptyEntries))
    }
    return , @()
}

# The remapping flags for a release build of $Target (a target triple; empty for the host) in $RepoRoot
function Get-KunlunRemapFlags {
    param([string]$RepoRoot, [string]$Target = '')
    $flags = @()
    $userHome = [Environment]::GetFolderPath('UserProfile')
    if ($userHome) { $flags += ('--remap-path-prefix={0}=~' -f $userHome.TrimEnd('\', '/')) }
    if ($env:CARGO_HOME) {
        $flags += ('--remap-path-prefix={0}=~\.cargo' -f [System.IO.Path]::GetFullPath($env:CARGO_HOME).TrimEnd('\', '/'))
    }
    $flags += ('--remap-path-prefix={0}=kunlun' -f [System.IO.Path]::GetFullPath($RepoRoot).TrimEnd('\', '/'))
    if ($env:CARGO_TARGET_DIR) {
        $targetDir = $env:CARGO_TARGET_DIR
        if (-not [System.IO.Path]::IsPathRooted($targetDir)) { $targetDir = Join-Path $RepoRoot $targetDir }
        $flags += ('--remap-path-prefix={0}=kunlun\target' -f [System.IO.Path]::GetFullPath($targetDir).TrimEnd('\', '/'))
    }
    if ($Target -like '*-windows-msvc' -or (-not $Target -and [System.IO.Path]::DirectorySeparatorChar -eq '\')) {
        $flags += '-Clink-arg=/PDBALTPATH:%_PDB%'
    }
    return , $flags
}

# The value of CARGO_ENCODED_RUSTFLAGS for a release build: the caller's flags, then the remapping flags
function Get-KunlunRemapRustflags {
    param([string]$RepoRoot, [string]$Target = '')
    $caller = Get-KunlunCallerRustflags
    $remap = Get-KunlunRemapFlags -RepoRoot $RepoRoot -Target $Target
    $all = @($caller) + @($remap)
    return ($all -join [string][char]0x1f)
}
