# app-connection: connection profiles and CA certificate checks shared by run-client.ps1, run-manager.ps1,
# pack-client.ps1, pack-manager.ps1 and publish-update.ps1 (Windows PowerShell 5.1+).
#
# Dot-source it after scripts\lib\klog.ps1; it only defines functions (and loads scripts\lib\release-local.ps1,
# which does the same) and does nothing else when it is loaded:
#   . (Join-Path $PSScriptRoot 'app-connection.ps1')
#
# Connection profiles are the connection.env files of the Apps: configs\app-connection\<profile>.env, dev (the
# local gateway of start-all) and release. Get-AppConnectionProfilePath is the only place that decides where a
# profile lives. A connection file has the dotenv syntax of the Apps and the keys KUNLUN_GATEWAY_ADDR,
# KUNLUN_GATEWAY_BACKUP_PORTS, KUNLUN_TLS_CA and, for the manager App only, KUNLUN_MANAGER_DIRECT_ADDR.
#
# CA source of a profile (Resolve-AppConnectionCaSource): -Ca when given; else dev takes the development
# gateway's logs\gateway-dev-ca.pem, release takes $env:KUNLUN_RELEASE_CA, else ReleaseCa of the release settings
# (scripts\dev\release.local.ps1, described in scripts\lib\release-local.ps1), else kunlun-ca\ca.pem in the user's
# home directory.
#
# CA checks (Test-AppConnectionCa), in this order:
#   1. The file exists.
#   2. It holds at least one CERTIFICATE block and no PRIVATE KEY text.
#   3. Every certificate decodes (X509Certificate2) and is a CA (basic constraints CA:TRUE).
#   4. release only: at least one certificate is valid now (all expired: refused; none valid yet: refused), and the
#      latest end of validity is at least 30 days away unless -AllowExpiringCa. dev skips the validity check: the
#      development gateway makes a new CA at every start.
#   5. The result names the subject, the end of validity in UTC and in UTC+08:00, the days left and the SHA-256
#      fingerprint of the certificate that ends last (the fingerprints of all of them with several certificates).
#
# A connection file whose gateway address is reachable from the internet must never be tracked by git
# (Test-AppConnectionTrackedPublicAddress): a public address belongs in a connection file outside the repository.

. (Join-Path $PSScriptRoot '..\lib\release-local.ps1')

# Path of the connection profile 'dev' or 'release'
function Get-AppConnectionProfilePath {
    param([string]$RepoRoot, [string]$ProfileName)
    return (Join-Path $RepoRoot ('configs\app-connection\{0}.env' -f $ProfileName))
}

# CA certificate of the release profile when neither -Ca nor $env:KUNLUN_RELEASE_CA names one: Path and Origin,
# release_local for ReleaseCa of the release settings, else default for kunlun-ca\ca.pem in the user's home
function Get-AppConnectionDefaultReleaseCa {
    param([string]$RepoRoot)
    $configured = Get-KunlunReleaseValue (Get-KunlunReleaseLocal -RepoRoot $RepoRoot) 'ReleaseCa'
    if ($configured) { return @{ Path = (ConvertTo-AppConnectionFullPath $configured); Origin = 'release_local' } }
    return @{ Path = (Join-Path $HOME 'kunlun-ca\ca.pem'); Origin = 'default' }
}

# CA certificate of the dev profile: written by the development gateway at every start
function Get-AppConnectionDevCa {
    param([string]$RepoRoot)
    return (Join-Path $RepoRoot 'logs\gateway-dev-ca.pem')
}

# Fewer days than this before the end of validity refuse a release CA (without -AllowExpiringCa)
function Get-AppConnectionCaMinDays {
    return 30
}

# Offset of the local time shown next to UTC times
function Get-AppConnectionLocalOffset {
    return [TimeSpan]::FromHours(8)
}

function ConvertTo-AppConnectionFullPath {
    param([string]$Path)
    return [System.IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path))
}

# The CA file to use: Path (full path) and Origin (argument, dev_gateway, KUNLUN_RELEASE_CA, release_local or
# default)
function Resolve-AppConnectionCaSource {
    param([string]$RepoRoot, [string]$ProfileName, [string]$Ca)
    if ($Ca) { return @{ Path = (ConvertTo-AppConnectionFullPath $Ca); Origin = 'argument' } }
    if ($ProfileName -ceq 'dev') { return @{ Path = (Get-AppConnectionDevCa $RepoRoot); Origin = 'dev_gateway' } }
    if ($env:KUNLUN_RELEASE_CA) {
        return @{ Path = (ConvertTo-AppConnectionFullPath $env:KUNLUN_RELEASE_CA); Origin = 'KUNLUN_RELEASE_CA' }
    }
    return (Get-AppConnectionDefaultReleaseCa -RepoRoot $RepoRoot)
}

# host:port with a DNS name, IPv4 address, or bracketed IPv6 address, and a port of 1-65535
function Test-AppConnectionHostPort {
    param([string]$Value)
    if ($Value -notmatch '^(?:[A-Za-z0-9._-]+|\[[0-9A-Fa-f:.]+\]):([0-9]{1,5})\z') { return $false }
    $port = [int]$Matches[1]
    return ($port -ge 1 -and $port -le 65535)
}

# The KUNLUN_GATEWAY_BACKUP_PORTS value of $Value: none (any case), or 1 to 4 different ports of 1-65535
# separated by commas, written without blanks and leading zeros; $null for anything else
function ConvertTo-AppConnectionBackupPorts {
    param([string]$Value)
    $v = $Value -replace '\s', ''
    if ($v -ieq 'none') { return 'none' }
    if ($v -notmatch '^[0-9]{1,5}(?:,[0-9]{1,5}){0,3}\z') { return $null }
    $ports = @()
    foreach ($item in $v.Split(',')) {
        $port = [int]$item
        if ($port -lt 1 -or $port -gt 65535 -or $ports -contains $port) { return $null }
        $ports += $port
    }
    return ($ports -join ',')
}

# Reads a connection file with the dotenv rules of the Apps (BOM, comments, export, quotes, inline comments
# after a blank). Returns Values (KEY -> value, the last line of a key wins) and Problem ('' when it parses).
function Read-AppConnectionFile {
    param([string]$Path)
    $values = @{}
    $strict = New-Object System.Text.UTF8Encoding -ArgumentList $false, $true
    try { $text = $strict.GetString([System.IO.File]::ReadAllBytes($Path)) }
    catch { return @{ Values = $values; Problem = ('cannot read it as UTF-8 text: {0}' -f $_.Exception.Message) } }
    if ($text.Length -gt 0 -and [int]$text[0] -eq 0xFEFF) { $text = $text.Substring(1) }
    $lines = $text -split "`r?`n"
    for ($n = 0; $n -lt $lines.Count; $n++) {
        $line = $lines[$n].TrimStart()
        if ($line -eq '' -or $line.StartsWith('#')) { continue }
        if ($line -match '^export[ \t]+(.*)\z') { $line = $Matches[1].TrimStart() }
        $eq = $line.IndexOf('=')
        if ($eq -lt 0) { return @{ Values = $values; Problem = ('line {0}: expected KEY=VALUE' -f ($n + 1)) } }
        $key = $line.Substring(0, $eq).TrimEnd()
        if ($key -cnotmatch '^[A-Za-z_][A-Za-z0-9_]*\z') {
            return @{ Values = $values; Problem = ('line {0}: invalid variable name "{1}"' -f ($n + 1), $key) }
        }
        $raw = $line.Substring($eq + 1)
        $rest = $raw.TrimStart(" `t".ToCharArray())
        if ($rest.StartsWith("'")) {
            $end = $rest.IndexOf("'", 1)
            if ($end -lt 0) { return @{ Values = $values; Problem = ('line {0}: unterminated single-quoted value' -f ($n + 1)) } }
            $value = $rest.Substring(1, $end - 1)
            $after = $rest.Substring($end + 1).TrimStart()
        }
        elseif ($rest.StartsWith('"')) {
            $sb = New-Object System.Text.StringBuilder
            $i = 1
            $closed = $false
            while ($i -lt $rest.Length) {
                $c = $rest[$i]
                if ($c -ceq [char]'"') { $closed = $true; break }
                if ($c -ceq [char]'\' -and $i + 1 -lt $rest.Length) {
                    $e = $rest[$i + 1]
                    switch -CaseSensitive ([string]$e) {
                        'n' { [void]$sb.Append("`n") }
                        'r' { [void]$sb.Append("`r") }
                        't' { [void]$sb.Append("`t") }
                        '"' { [void]$sb.Append('"') }
                        '\' { [void]$sb.Append('\') }
                        '$' { [void]$sb.Append('$') }
                        default { [void]$sb.Append('\').Append($e) }
                    }
                    $i += 2
                    continue
                }
                [void]$sb.Append($c)
                $i++
            }
            if (-not $closed) { return @{ Values = $values; Problem = ('line {0}: unterminated double-quoted value' -f ($n + 1)) } }
            $value = $sb.ToString()
            $after = $rest.Substring($i + 1).TrimStart()
        }
        else {
            $m = [regex]::Match($raw, '[ \t]#')
            if ($m.Success) { $raw = $raw.Substring(0, $m.Index) }
            $value = $raw.Trim()
            $after = ''
        }
        if ($after -ne '' -and -not $after.StartsWith('#')) {
            return @{ Values = $values; Problem = ('line {0}: unexpected text after the closing quote' -f ($n + 1)) }
        }
        $values[$key] = $value
    }
    return @{ Values = $values; Problem = '' }
}

# Checks a connection file. Returns Ok, Problem, Warnings, Addr, HostName, BackupPorts (as written, '' for the
# default), CaCandidates and Sha256 (of the file). -RequireCertsCa (App packages) refuses a KUNLUN_TLS_CA that
# does not list certs/ca.pem, where packages put the CA; without it that is a warning.
function Test-AppConnectionFile {
    param([string]$Path, [switch]$RequireCertsCa)
    $r = @{ Ok = $false; Problem = ''; Warnings = @(); Addr = ''; HostName = ''; BackupPorts = ''; CaCandidates = @(); Sha256 = '' }
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        $r.Problem = 'connection file not found'
        # A git-ignored profile is made from its committed template
        $template = $Path + '.example'
        if (Test-Path -LiteralPath $template -PathType Leaf) {
            $r.Problem = 'connection file not found; copy {0} to {1} and set its gateway address' -f (Split-Path -Leaf $template), (Split-Path -Leaf $Path)
        }
        return $r
    }
    $read = Read-AppConnectionFile $Path
    if ($read.Problem) { $r.Problem = $read.Problem; return $r }
    $v = $read.Values
    $known = @('KUNLUN_GATEWAY_ADDR', 'KUNLUN_GATEWAY_BACKUP_PORTS', 'KUNLUN_TLS_CA', 'KUNLUN_MANAGER_DIRECT_ADDR')
    foreach ($k in @($v.Keys | Sort-Object)) {
        if ($known -cnotcontains $k) { $r.Warnings += ('{0} is not a connection setting; the Apps ignore it' -f $k) }
    }
    $addr = ''
    if ($v.ContainsKey('KUNLUN_GATEWAY_ADDR')) { $addr = $v['KUNLUN_GATEWAY_ADDR'] }
    if (-not $addr) { $r.Problem = 'KUNLUN_GATEWAY_ADDR is missing or empty'; return $r }
    if (-not (Test-AppConnectionHostPort $addr)) {
        $r.Problem = ('KUNLUN_GATEWAY_ADDR "{0}" is not host:port with a port of 1-65535' -f $addr)
        return $r
    }
    $r.Addr = $addr
    $r.HostName = $addr.Substring(0, $addr.LastIndexOf(':')).Trim('[', ']')
    if ($v.ContainsKey('KUNLUN_GATEWAY_BACKUP_PORTS') -and $v['KUNLUN_GATEWAY_BACKUP_PORTS'].Trim()) {
        if ($null -eq (ConvertTo-AppConnectionBackupPorts $v['KUNLUN_GATEWAY_BACKUP_PORTS'])) {
            $r.Problem = ('KUNLUN_GATEWAY_BACKUP_PORTS "{0}" is not 1 to 4 different ports of 1-65535 separated by commas, or none' -f $v['KUNLUN_GATEWAY_BACKUP_PORTS'])
            return $r
        }
        $r.BackupPorts = $v['KUNLUN_GATEWAY_BACKUP_PORTS'].Trim()
    }
    if ($v.ContainsKey('KUNLUN_MANAGER_DIRECT_ADDR') -and $v['KUNLUN_MANAGER_DIRECT_ADDR'].Trim() -and
        -not (Test-AppConnectionHostPort $v['KUNLUN_MANAGER_DIRECT_ADDR'].Trim())) {
        $r.Problem = ('KUNLUN_MANAGER_DIRECT_ADDR "{0}" is not host:port' -f $v['KUNLUN_MANAGER_DIRECT_ADDR'])
        return $r
    }
    $caValue = 'certs/ca.pem;ca.pem'
    if ($v.ContainsKey('KUNLUN_TLS_CA') -and $v['KUNLUN_TLS_CA'].Trim()) { $caValue = $v['KUNLUN_TLS_CA'] }
    $candidates = @($caValue.Split(';') | ForEach-Object { $_.Trim() } | Where-Object { $_ -ne '' })
    if ($candidates.Count -eq 0) { $r.Problem = ('KUNLUN_TLS_CA "{0}" names no file' -f $caValue); return $r }
    $r.CaCandidates = $candidates
    $listsCerts = $false
    foreach ($c in $candidates) {
        if (($c.Replace('\', '/') -replace '^\./', '') -ieq 'certs/ca.pem') { $listsCerts = $true }
    }
    if (-not $listsCerts) {
        $msg = ('KUNLUN_TLS_CA "{0}" does not list certs/ca.pem, where the CA certificate is put' -f $caValue)
        if ($RequireCertsCa) { $r.Problem = $msg; return $r }
        $r.Warnings += $msg
    }
    $r.Sha256 = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
    $r.Ok = $true
    return $r
}

# Whether a gateway host is reachable from the internet: everything except loopback, private, link-local and
# 100.64.0.0/10 (carrier-grade NAT, Tailscale) addresses, IPv6 loopback, unique-local and link-local addresses,
# localhost, names without a dot and *.ts.net names (Tailscale)
function Test-AppConnectionPublicHost {
    param([string]$HostName)
    $h = $HostName.Trim('[', ']').ToLowerInvariant()
    $ip = $null
    if ([System.Net.IPAddress]::TryParse($h, [ref]$ip)) {
        if ($ip.AddressFamily -eq [System.Net.Sockets.AddressFamily]::InterNetwork) {
            $b = $ip.GetAddressBytes()
            if ($b[0] -eq 127 -or $b[0] -eq 10 -or $b[0] -eq 0) { return $false }
            if ($b[0] -eq 172 -and $b[1] -ge 16 -and $b[1] -le 31) { return $false }
            if ($b[0] -eq 192 -and $b[1] -eq 168) { return $false }
            if ($b[0] -eq 169 -and $b[1] -eq 254) { return $false }
            if ($b[0] -eq 100 -and $b[1] -ge 64 -and $b[1] -le 127) { return $false }
            return $true
        }
        $b = $ip.GetAddressBytes()
        if ([System.Net.IPAddress]::IsLoopback($ip)) { return $false }
        if (($b[0] -band 0xFE) -eq 0xFC) { return $false }
        if ($b[0] -eq 0xFE -and ($b[1] -band 0xC0) -eq 0x80) { return $false }
        return $true
    }
    if ($h -eq 'localhost' -or $h.EndsWith('.localhost')) { return $false }
    if (-not $h.Contains('.')) { return $false }
    if ($h.EndsWith('.ts.net')) { return $false }
    return $true
}

# '' when the connection file may be used; the reason when its gateway host is public and git tracks the file.
# Returns Problem and Warning (git missing, so the file could not be checked).
function Test-AppConnectionTrackedPublicAddress {
    param([string]$Path, [string]$HostName)
    $r = @{ Problem = ''; Warning = '' }
    if (-not (Test-AppConnectionPublicHost $HostName)) { return $r }
    if (-not (Get-Command git -ErrorAction SilentlyContinue)) {
        $r.Warning = ('the gateway host {0} is a public address and git is not found to check that git does not track the file' -f $HostName)
        return $r
    }
    $full = ConvertTo-AppConnectionFullPath $Path
    $ErrorActionPreference = 'Continue'
    $null = & git -C (Split-Path -Parent $full) ls-files --error-unmatch -- (Split-Path -Leaf $full) 2>$null
    if ($LASTEXITCODE -eq 0) {
        $r.Problem = ('the gateway host {0} is a public address and git tracks the file; a public address must never be committed: move the file out of the repository (git rm --cached) and pass it with -ConnectionFile' -f $HostName)
    }
    return $r
}

# SHA-256 of DER bytes as colon-separated uppercase hex, the form of openssl x509 -fingerprint -sha256
function Get-AppConnectionFingerprint {
    param([byte[]]$Der)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try { $hash = $sha.ComputeHash($Der) }
    finally { $sha.Dispose() }
    return (($hash | ForEach-Object { $_.ToString('X2') }) -join ':')
}

# Checks a CA certificate file with the rules in the header. Returns Ok, Problem, Warnings, Count, Subject,
# NotAfterUtc, DaysLeft, Fingerprints and Summary (key=value text for the log). ProfileName dev skips the
# validity check. -Now replaces the clock (UTC).
function Test-AppConnectionCa {
    param([string]$Path, [string]$ProfileName, [switch]$AllowExpiringCa, $Now = $null)
    $r = @{ Ok = $false; Problem = ''; Warnings = @(); Count = 0; Subject = ''; NotAfterUtc = $null; DaysLeft = 0;
        Fingerprints = @(); Summary = '' }
    if ($null -eq $Now) { $Now = [DateTime]::UtcNow }
    $inv = [Globalization.CultureInfo]::InvariantCulture
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { $r.Problem = 'CA certificate not found'; return $r }
    $bytes = [System.IO.File]::ReadAllBytes($Path)
    $text = [System.Text.Encoding]::GetEncoding(28591).GetString($bytes)
    if ($text.Contains('PRIVATE KEY')) { $r.Problem = 'the file contains a private key; pass the CA certificate (ca.pem) only'; return $r }
    $blocks = [regex]::Matches($text, '-----BEGIN CERTIFICATE-----([\s\S]*?)-----END CERTIFICATE-----')
    if ($blocks.Count -eq 0) { $r.Problem = 'not a PEM certificate (no -----BEGIN CERTIFICATE----- block)'; return $r }
    $certs = @()
    $n = 0
    foreach ($b in $blocks) {
        $n++
        try {
            $der = [Convert]::FromBase64String(($b.Groups[1].Value -replace '\s', ''))
            $cert = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2 -ArgumentList (, $der)
        }
        catch {
            $r.Problem = ('certificate {0} is not a valid X.509 certificate' -f $n)
            return $r
        }
        $isCa = $false
        foreach ($ext in $cert.Extensions) {
            if ($ext.Oid.Value -ne '2.5.29.19') { continue }
            $bc = $ext -as [System.Security.Cryptography.X509Certificates.X509BasicConstraintsExtension]
            if ($null -eq $bc) { $bc = New-Object System.Security.Cryptography.X509Certificates.X509BasicConstraintsExtension -ArgumentList $ext, $ext.Critical }
            if ($bc.CertificateAuthority) { $isCa = $true }
        }
        if (-not $isCa) {
            $r.Problem = ('certificate {0} ({1}) is not a CA certificate' -f $n, $cert.Subject)
            return $r
        }
        $certs += , @{ Subject = $cert.Subject; NotBefore = $cert.NotBefore.ToUniversalTime(); NotAfter = $cert.NotAfter.ToUniversalTime();
            Fingerprint = (Get-AppConnectionFingerprint $der) }
    }
    $r.Count = $certs.Count
    $r.Fingerprints = @($certs | ForEach-Object { $_.Fingerprint })
    $last = $certs[0]
    foreach ($c in $certs) { if ($c.NotAfter -gt $last.NotAfter) { $last = $c } }
    $r.Subject = $last.Subject
    $r.NotAfterUtc = $last.NotAfter
    $r.DaysLeft = [int][Math]::Floor(($last.NotAfter - $Now).TotalDays)
    $local = (New-Object System.DateTimeOffset -ArgumentList ([DateTime]::SpecifyKind($last.NotAfter, [DateTimeKind]::Utc))).ToOffset((Get-AppConnectionLocalOffset))
    $utcText = $last.NotAfter.ToString("yyyy-MM-dd'T'HH:mm:ss'Z'", $inv)
    $r.Summary = ('ca="{0}" subject="{1}" not_after={2} not_after_local="{3}" days_left={4} sha256={5}' -f $Path, $last.Subject,
        $utcText, $local.ToString('yyyy-MM-dd HH:mm:ss zzz', $inv), $r.DaysLeft, ($r.Fingerprints -join ','))
    if ($certs.Count -gt 1) { $r.Summary += (' certificates={0}' -f $certs.Count) }
    if ($ProfileName -ceq 'release') {
        $valid = @($certs | Where-Object { $_.NotBefore -le $Now -and $_.NotAfter -ge $Now })
        $expired = @($certs | Where-Object { $_.NotAfter -lt $Now })
        if ($expired.Count -eq $certs.Count) {
            $r.Problem = ('the CA certificate expired at {0}' -f $utcText)
            return $r
        }
        if ($valid.Count -eq 0) {
            $r.Problem = 'no certificate of the file is valid yet; check the clock of this machine'
            return $r
        }
        $minDays = Get-AppConnectionCaMinDays
        if (($last.NotAfter - $Now).TotalDays -lt $minDays) {
            $msg = ('the CA certificate ends at {0}, in {1} days, under the {2} days a package needs' -f $utcText, $r.DaysLeft, $minDays)
            if (-not $AllowExpiringCa) {
                $r.Problem = ('{0}; prepare its successor, or pass -AllowExpiringCa' -f $msg)
                return $r
            }
            $r.Warnings += ('{0}; allowed by -AllowExpiringCa' -f $msg)
        }
    }
    $r.Ok = $true
    return $r
}

# Writes <ExeDir>\connection.env (the header line, then the connection file) and copies the CA certificate to
# <ExeDir>\certs\ca.pem, so that an App started from <ExeDir> finds both
function Write-AppConnectionStage {
    param([string]$ExeDir, [string]$ConnectionFile, [string]$CaPath, [string]$Header)
    New-Item -ItemType Directory -Force -Path (Join-Path $ExeDir 'certs') | Out-Null
    $strict = New-Object System.Text.UTF8Encoding -ArgumentList $false, $true
    $body = $strict.GetString([System.IO.File]::ReadAllBytes($ConnectionFile))
    if ($body.Length -gt 0 -and [int]$body[0] -eq 0xFEFF) { $body = $body.Substring(1) }
    $body = $body.Replace("`r`n", "`n")
    if (-not $body.EndsWith("`n")) { $body += "`n" }
    $utf8 = New-Object System.Text.UTF8Encoding -ArgumentList $false
    [System.IO.File]::WriteAllText((Join-Path $ExeDir 'connection.env'), ('# {0}' -f $Header) + "`n" + $body, $utf8)
    [System.IO.File]::WriteAllBytes((Join-Path $ExeDir 'certs\ca.pem'), [System.IO.File]::ReadAllBytes($CaPath))
}
