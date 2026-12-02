# release-local: the release settings of this machine (Windows PowerShell 5.1+), read from
# scripts\dev\release.local.ps1, which git ignores (template: scripts\dev\release.local.ps1.example). They name
# the hosts, the CA certificate and the signing key of a deployment, so they stay out of the repository.
# publish-update.ps1, announce.ps1 and the release CA default of app-connection.ps1 read them.
#
# Dot-source it; it only defines functions and does nothing when it is loaded:
#   . (Join-Path $RepoRoot 'scripts\lib\release-local.ps1')
#
# The settings file is PowerShell that sets one hashtable, $KunlunRelease. Every key is optional:
#   Targets    ordered hashtable, target name -> @{ SshHost; Root; Admin; Repo }: the environments reached over
#              ssh by publish-update.ps1 -Upload and announce.ps1 (both also know the target local, this
#              machine, which is never a row here).
#                SshHost  user@host of the host of kunlun-system (required)
#                Root     [client_update] root of that kunlun-system, ~/ being the ssh user's home directory
#                         (default ~/kunlun/updates/trading-app)
#                Admin    its administration interface as seen on that host (default http://127.0.0.1:7779)
#                Repo     the repository whose target/release/kunlun-system sends announcements, relative to the
#                         ssh user's home directory (default kunlun)
#   MacHost    user@host of the macOS build host (publish-update.ps1 -Build, mac step)
#   ReleaseCa  the gateway CA certificate (public PEM) of the release connection profile
#   KeyFile    the secret update signing key (publish-update.ps1 -Build, sign step)
#
# $env:KUNLUN_RELEASE_LOCAL names another settings file. Parameters of the scripts take precedence over the file.

# Path of the settings file
function Get-KunlunReleaseLocalPath {
    param([string]$RepoRoot)
    if ($env:KUNLUN_RELEASE_LOCAL) { return [System.IO.Path]::GetFullPath($env:KUNLUN_RELEASE_LOCAL) }
    return (Join-Path $RepoRoot 'scripts\dev\release.local.ps1')
}

# The settings as a dictionary; an empty one when the file does not exist. Throws when the file fails or sets no
# hashtable.
function Get-KunlunReleaseLocal {
    param([string]$RepoRoot)
    $path = Get-KunlunReleaseLocalPath -RepoRoot $RepoRoot
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { return @{} }
    $KunlunRelease = $null
    . $path
    if ($KunlunRelease -isnot [System.Collections.IDictionary]) {
        throw ('{0} does not set $KunlunRelease to a hashtable (template: scripts\dev\release.local.ps1.example)' -f $path)
    }
    return $KunlunRelease
}

# One value of a dictionary as a string, '' when it is missing or empty
function Get-KunlunReleaseValue {
    param($Map, [string]$Name)
    if ($Map -isnot [System.Collections.IDictionary] -or -not $Map.Contains($Name) -or $null -eq $Map[$Name]) { return '' }
    return ([string]$Map[$Name]).Trim()
}

# The ssh targets of the settings: an ordered dictionary, target name -> @{ Transport = 'ssh'; SshHost; Root;
# Admin; Repo; AllowDirty = $false }. Throws for a row that is not a hashtable, has no SshHost, or is named local.
function Get-KunlunReleaseTargets {
    param($Settings)
    $out = [ordered]@{}
    if ($Settings -isnot [System.Collections.IDictionary] -or -not $Settings.Contains('Targets') -or $null -eq $Settings['Targets']) {
        return , $out
    }
    $rows = $Settings['Targets']
    if ($rows -isnot [System.Collections.IDictionary]) { throw 'Targets of the release settings must be a hashtable of target name -> settings' }
    foreach ($key in @($rows.Keys)) {
        $name = [string]$key
        $row = $rows[$key]
        if ($name -ceq 'local') { throw 'the release settings name a target local, which is this machine and built in' }
        if ($row -isnot [System.Collections.IDictionary]) { throw ('target {0} of the release settings is not a hashtable' -f $name) }
        $sshHost = Get-KunlunReleaseValue $row 'SshHost'
        if (-not $sshHost) { throw ('target {0} of the release settings has no SshHost' -f $name) }
        $root = Get-KunlunReleaseValue $row 'Root'
        if (-not $root) { $root = '~/kunlun/updates/trading-app' }
        $admin = Get-KunlunReleaseValue $row 'Admin'
        if (-not $admin) { $admin = 'http://127.0.0.1:7779' }
        $repo = Get-KunlunReleaseValue $row 'Repo'
        if (-not $repo) { $repo = 'kunlun' }
        $out[$name] = @{ Transport = 'ssh'; SshHost = $sshHost; Root = $root; Admin = $admin; Repo = $repo; AllowDirty = $false }
    }
    return , $out
}

# The names of the ssh targets for messages: 'a, b', or a hint at the settings file when there is none
function Format-KunlunReleaseTargetNames {
    param($Targets)
    $names = @($Targets.Keys | Where-Object { $_ -cne 'local' })
    if ($names.Count -eq 0) { return 'none set: scripts\dev\release.local.ps1 is missing or names none, template release.local.ps1.example' }
    return ($names -join ', ')
}
