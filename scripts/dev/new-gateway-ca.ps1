<#
.SYNOPSIS
    Creates a gateway CA that ends at a fixed time together with its server certificate, or re-issues only the server certificate of an existing CA (Windows PowerShell 5.1+).

.DESCRIPTION
    Output:
      <OutDir>\ca.pem          CA certificate (public): what clients trust (App packages, kunlun-cli --ca)
      <OutDir>\ca.key          CA private key: keep it offline, with an encrypted backup on another
                               offline medium; never on a server, a build machine or a synced folder
      <ServerDir>\server.pem   server certificate followed by the CA certificate (gateway KUNLUN_TLS_CERT)
      <ServerDir>\server.key   server private key (gateway KUNLUN_TLS_KEY)

    Steps:
      1. Checks the options before anything is written: -OutDir holds neither ca.pem nor ca.key
         (with -ServerOnly: holds both); -ServerDir holds neither server.pem nor server.key; -San has
         at least one name and no name twice; -NotAfter is a date or an RFC 3339 time in the future.
      2. Builds kunlun-secret with cargo build --release --locked -p kunlun-secret, unless -SecretExe
         names a built one.
      3. kunlun-secret tls-cert init-ca --name <Name> --not-after <NotAfter> --out-dir <OutDir>
         (left out with -ServerOnly).
      4. kunlun-secret tls-cert issue-server --ca-dir <OutDir> --san <each -San> --not-after ca
         --out-dir <ServerDir>: the server certificate ends in the same second as the CA.
      5. Checks the results with kunlun-secret tls-cert show --json: ca.pem holds one CA certificate
         that ends at -NotAfter (with -ServerOnly: that has not expired); server.pem holds a
         certificate that is no CA, is issued by the CA, ends in the same second as the CA and names
         exactly the -San names in their order, followed by the CA certificate itself.
      6. Prints a summary and the next steps. No private key is ever read or printed.

    -NotAfter takes the forms of kunlun-secret --not-after: a date YYYY-MM-DD, meaning 23:59:59
    UTC+08:00 of that day (2027-01-31 is 2027-01-31T15:59:59Z), or an RFC 3339 time with an offset,
    such as 2027-01-31T23:59:59+08:00 or 2027-01-31T15:59:59Z (a fraction of a second is dropped).

    Clients that verify with rustls (the trading App, the manager App, kunlun-cli, the SDK) never
    check the validity of the CA certificate itself; they stop connecting when the server
    certificate expires. A server certificate cannot end after its CA, so ending both in the same
    second makes -NotAfter the moment clients stop connecting.

    -ServerOnly re-issues only the server certificate with the CA already in -OutDir, for example
    when the gateway's names or addresses change. Clients keep their ca.pem; only the gateway's
    server.pem and server.key change.

    -San takes every DNS name and IP address clients put in the gateway address; the script has no
    default names. Give DNS names in lowercase and IP addresses in their usual short form
    (kunlun-secret writes them so, and step 5 compares the names as written).

    A failure after kunlun-secret started writing removes every file and directory this run
    created, so the run can be repeated; the CA used by -ServerOnly is never touched.

    Exit codes: 0 success; 1 build failure, kunlun-secret failure, or a check of step 5 that fails;
    2 invalid options or inputs (nothing is written).

    cargo always runs from this PowerShell script because Git Bash /usr/bin/link shadows MSVC link.exe.

.PARAMETER NotAfter
    End of validity of the new CA and of its server certificate: YYYY-MM-DD (23:59:59 UTC+08:00 that
    day) or an RFC 3339 time with an offset. Not used with -ServerOnly, where the server certificate
    ends with the existing CA.

.PARAMETER Name
    Common name of the new CA, e.g. 'kunlun gateway CA 2027-01-31'. Not used with -ServerOnly.

.PARAMETER OutDir
    Directory of ca.pem and ca.key: created for a new CA (it must not hold either file yet), read
    with -ServerOnly (it must hold both).

.PARAMETER San
    DNS names and IP addresses of the gateway, at least one: -San a,b,c or a single 'a,b,c'. The
    first one also becomes the subject name of the server certificate.

.PARAMETER ServerDir
    Directory of server.pem and server.key (created when missing; it must not hold either file yet).

.PARAMETER SecretExe
    A built kunlun-secret executable; skips cargo build.

.PARAMETER ServerOnly
    Re-issue only the server certificate with the existing CA in -OutDir.

.PARAMETER Help
    Shows this help (also -h or --help).

.PARAMETER ExtraArgs
    Receives --help; any other unrecognized argument stops the script with exit code 2.

.EXAMPLE
    .\scripts\dev\new-gateway-ca.ps1 -NotAfter 2027-01-31 -Name 'kunlun gateway CA 2027-01-31' -OutDir <ca-dir>\ca-2027-01-31 -ServerDir <ca-dir>\ca-2027-01-31\gateway -San gateway-host,<gateway-private-ip>,192.0.2.10,localhost,127.0.0.1,<public IP>

.EXAMPLE
    .\scripts\dev\new-gateway-ca.ps1 -ServerOnly -OutDir <ca-dir>\ca-2027-01-31 -ServerDir <ca-dir>\ca-2027-01-31\gateway-2 -San gateway-host,<gateway-private-ip>,localhost,127.0.0.1
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string]$NotAfter = '',
    [string]$Name = '',
    [string]$OutDir = '',
    [string[]]$San = @(),
    [string]$ServerDir = '',
    [string]$SecretExe = '',
    [switch]$ServerOnly,
    [Alias('h')][switch]$Help,
    [Parameter(ValueFromRemainingArguments = $true, DontShow = $true)][string[]]$ExtraArgs
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
. (Join-Path $RepoRoot 'scripts\lib\klog.ps1')

$Invariant = [System.Globalization.CultureInfo]::InvariantCulture
$Utf8NoBom = New-Object System.Text.UTF8Encoding -ArgumentList $false
# Time text of kunlun-secret tls-cert show
$UtcFormat = "yyyy-MM-dd'T'HH:mm:ss'Z'"
# A bare date ends at 23:59:59 of that day at this offset
$DateOffset = [TimeSpan]::FromHours(8)
# Files and directories created by this run, in creation order; removed after a failure
$script:Created = @()
$script:SecretPath = ''

# Logs the error, removes what this run created (newest first), and exits with the given code
function Exit-Ca {
    param([int]$Code, [string]$Namespace, [string]$Message)
    Write-KLog 'ERROR' $Namespace $Message
    for ($i = $script:Created.Count - 1; $i -ge 0; $i--) {
        $p = $script:Created[$i]
        if (-not (Test-Path -LiteralPath $p)) { continue }
        # A directory is removed only when it is empty, so nothing else written there is lost
        if ((Test-Path -LiteralPath $p -PathType Container) -and @(Get-ChildItem -LiteralPath $p -Force).Count -gt 0) {
            Write-KLog 'WARN' 'ca.cleanup' ('msg="not removed: not empty" path="{0}"' -f $p)
            continue
        }
        try {
            Remove-Item -LiteralPath $p -Force
            Write-KLog 'WARN' 'ca.cleanup' ('removed="{0}"' -f $p)
        }
        catch {
            Write-KLog 'WARN' 'ca.cleanup' ('msg="not removed" path="{0}"' -f $p)
        }
    }
    exit $Code
}

function Resolve-UserPath {
    param([string]$Path)
    return [System.IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path))
}

# -NotAfter as a UTC DateTime, or $null when it is neither YYYY-MM-DD nor an RFC 3339 time with an offset
function ConvertTo-NotAfterUtc {
    param([string]$Value)
    $v = $Value.Trim()
    try {
        if ($v -cmatch '^(\d{4})-(\d{2})-(\d{2})$') {
            $local = New-Object System.DateTimeOffset -ArgumentList ([int]$Matches[1]), ([int]$Matches[2]), ([int]$Matches[3]), 23, 59, 59, $DateOffset
            return $local.UtcDateTime
        }
        if ($v -cmatch '^(\d{4})-(\d{2})-(\d{2})[Tt](\d{2}):(\d{2}):(\d{2})(\.\d+)?([Zz]|[+-]\d{2}:\d{2})$') {
            $offset = [TimeSpan]::Zero
            $zone = $Matches[8]
            if ($zone -ne 'Z') {
                $sign = 1
                if ($zone.StartsWith('-')) { $sign = -1 }
                $offset = New-Object System.TimeSpan -ArgumentList ($sign * [int]$zone.Substring(1, 2)), ($sign * [int]$zone.Substring(4, 2)), 0
            }
            $t = New-Object System.DateTimeOffset -ArgumentList ([int]$Matches[1]), ([int]$Matches[2]), ([int]$Matches[3]), ([int]$Matches[4]), ([int]$Matches[5]), ([int]$Matches[6]), $offset
            return $t.UtcDateTime
        }
    }
    catch {
        return $null
    }
    return $null
}

# Text of a time value of show --json: kept as written, or formatted back when the JSON reader made it a DateTime
function Get-TimeText {
    param($Value)
    if ($Value -is [DateTime]) { return $Value.ToUniversalTime().ToString($UtcFormat, $Invariant) }
    return [string]$Value
}

# Runs kunlun-secret; its output goes to the console. Returns the exit code.
function Invoke-Secret {
    param([string[]]$Arguments)
    $ErrorActionPreference = 'Continue'
    & $script:SecretPath @Arguments | Out-Host
    return $LASTEXITCODE
}

# The certificates of a PEM file as kunlun-secret tls-cert show --json reports them; $null when it fails
function Get-Certificates {
    param([string]$Path)
    $ErrorActionPreference = 'Continue'
    $previous = $null
    try {
        $previous = [Console]::OutputEncoding
        [Console]::OutputEncoding = $Utf8NoBom
    }
    catch {
        $previous = $null
    }
    try {
        $lines = @(& $script:SecretPath tls-cert show $Path --json)
        $code = $LASTEXITCODE
    }
    finally {
        if ($null -ne $previous) {
            try { [Console]::OutputEncoding = $previous } catch { }
        }
    }
    if ($code -ne 0) { return $null }
    $parsed = ($lines -join "`n") | ConvertFrom-Json
    $list = @()
    foreach ($item in $parsed) { $list += $item }
    return , $list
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
    Exit-Ca 2 'ca.args' ('msg="unknown argument: {0}; see -Help"' -f ($unknown -join ' '))
}

$mode = 'new-ca'
if ($ServerOnly) { $mode = 'server-only' }

if ([string]::IsNullOrWhiteSpace($OutDir)) { Exit-Ca 2 'ca.args' 'msg="-OutDir is required"' }
if ([string]::IsNullOrWhiteSpace($ServerDir)) { Exit-Ca 2 'ca.args' 'msg="-ServerDir is required"' }
$outFull = Resolve-UserPath $OutDir
$serverFull = Resolve-UserPath $ServerDir
foreach ($dir in @($outFull, $serverFull)) {
    if (Test-Path -LiteralPath $dir -PathType Leaf) {
        Exit-Ca 2 'ca.args' ('msg="not a directory" path="{0}"' -f $dir)
    }
}
$caPem = Join-Path $outFull 'ca.pem'
$caKey = Join-Path $outFull 'ca.key'
$serverPem = Join-Path $serverFull 'server.pem'
$serverKey = Join-Path $serverFull 'server.key'

$expectedNotAfter = ''
$name = $Name.Trim()
if ($ServerOnly) {
    if ($NotAfter -or $Name) {
        Exit-Ca 2 'ca.args' 'msg="-ServerOnly re-issues the server certificate of an existing CA, ending with it; leave out -NotAfter and -Name"'
    }
    foreach ($f in @($caPem, $caKey)) {
        if (-not (Test-Path -LiteralPath $f -PathType Leaf)) {
            Exit-Ca 2 'ca.args' ('msg="-ServerOnly needs the existing CA in -OutDir" missing="{0}"' -f $f)
        }
    }
}
else {
    if (-not $name) { Exit-Ca 2 'ca.args' 'msg="-Name is required: the common name of the new CA"' }
    if ($name -match '[\x00-\x1f\x7f]') { Exit-Ca 2 'ca.args' 'msg="-Name must not contain control characters"' }
    if ([string]::IsNullOrWhiteSpace($NotAfter)) {
        Exit-Ca 2 'ca.args' 'msg="-NotAfter is required: YYYY-MM-DD (23:59:59 UTC+08:00 that day) or an RFC 3339 time"'
    }
    $notAfterUtc = ConvertTo-NotAfterUtc $NotAfter
    if ($null -eq $notAfterUtc) {
        Exit-Ca 2 'ca.args' ('msg="-NotAfter must be YYYY-MM-DD (23:59:59 UTC+08:00 that day) or an RFC 3339 time with an offset such as 2027-01-31T23:59:59+08:00" value="{0}"' -f $NotAfter)
    }
    if ($notAfterUtc -le [DateTime]::UtcNow) {
        Exit-Ca 2 'ca.args' ('msg="-NotAfter is not in the future" not_after={0}' -f $notAfterUtc.ToString($UtcFormat, $Invariant))
    }
    $expectedNotAfter = $notAfterUtc.ToString($UtcFormat, $Invariant)
    foreach ($f in @($caPem, $caKey)) {
        if (Test-Path -LiteralPath $f) {
            Exit-Ca 2 'ca.args' ('msg="-OutDir already holds a CA; refusing to replace it (choose a new directory, or use -ServerOnly to re-issue only the server certificate)" path="{0}"' -f $f)
        }
    }
}
foreach ($f in @($serverPem, $serverKey)) {
    if (Test-Path -LiteralPath $f) {
        Exit-Ca 2 'ca.args' ('msg="-ServerDir already holds a server certificate; choose a new directory" path="{0}"' -f $f)
    }
}

$sans = @()
foreach ($item in $San) {
    foreach ($part in ($item -split ',')) {
        $t = $part.Trim()
        if ($t) { $sans += $t }
    }
}
if ($sans.Count -eq 0) {
    Exit-Ca 2 'ca.args' 'msg="-San needs at least one DNS name or IP address of the gateway"'
}
$seen = @{}
foreach ($s in $sans) {
    if ($s -cnotmatch '^[A-Za-z0-9.:*_-]+$') {
        Exit-Ca 2 'ca.args' ('msg="-San takes DNS names and IP addresses only" value="{0}"' -f $s)
    }
    $key = $s.ToLowerInvariant()
    if ($seen.ContainsKey($key)) {
        Exit-Ca 2 'ca.args' ('msg="-San lists a name twice" value="{0}"' -f $s)
    }
    $seen[$key] = $true
}

# ---------------------------------------------------------------- kunlun-secret
if ($SecretExe) {
    $script:SecretPath = Resolve-UserPath $SecretExe
    if (-not (Test-Path -LiteralPath $script:SecretPath -PathType Leaf)) {
        Exit-Ca 2 'ca.args' ('msg="-SecretExe not found" path="{0}"' -f $script:SecretPath)
    }
}
else {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        Exit-Ca 1 'ca.build' 'msg="cargo not found; install Rust or pass -SecretExe"'
    }
    $targetDir = $env:CARGO_TARGET_DIR
    if ([string]::IsNullOrEmpty($targetDir)) { $targetDir = Join-Path $RepoRoot 'target' }
    Write-KLog 'INFO' 'ca.build' 'cmd="cargo build --release --locked -p kunlun-secret"'
    Push-Location -LiteralPath $RepoRoot
    try {
        $ErrorActionPreference = 'Continue'
        & cargo build --release --locked -p kunlun-secret
        $buildExit = $LASTEXITCODE
        $ErrorActionPreference = 'Stop'
    }
    finally {
        Pop-Location
    }
    if ($buildExit -ne 0) { Exit-Ca 1 'ca.build' ('exit={0}' -f $buildExit) }
    $script:SecretPath = Join-Path $targetDir 'release\kunlun-secret.exe'
    if (-not (Test-Path -LiteralPath $script:SecretPath -PathType Leaf)) {
        Exit-Ca 1 'ca.build' ('msg="kunlun-secret not found after the build" path="{0}"' -f $script:SecretPath)
    }
}
Write-KLog 'INFO' 'ca.start' ('mode={0} out_dir="{1}" server_dir="{2}" sans="{3}" secret="{4}"' -f $mode, $outFull, $serverFull, ($sans -join ','), $script:SecretPath)

# ---------------------------------------------------------------- CA
if (-not $ServerOnly) {
    if (-not (Test-Path -LiteralPath $outFull)) { $script:Created += $outFull }
    $script:Created += @($caKey, $caPem)
    Write-KLog 'INFO' 'ca.init' ('name="{0}" not_after={1}' -f $name, $expectedNotAfter)
    $code = Invoke-Secret @('tls-cert', 'init-ca', '--name', $name, '--not-after', $NotAfter.Trim(), '--out-dir', $outFull)
    if ($code -ne 0) { Exit-Ca 1 'ca.init' ('msg="kunlun-secret tls-cert init-ca failed" exit={0}' -f $code) }
}

# ---------------------------------------------------------------- server certificate
if (-not (Test-Path -LiteralPath $serverFull)) { $script:Created += $serverFull }
$script:Created += @($serverKey, $serverPem)
$issueArgs = @('tls-cert', 'issue-server', '--ca-dir', $outFull)
foreach ($s in $sans) { $issueArgs += @('--san', $s) }
$issueArgs += @('--not-after', 'ca', '--out-dir', $serverFull)
Write-KLog 'INFO' 'ca.issue' ('sans="{0}" not_after=ca' -f ($sans -join ','))
$code = Invoke-Secret $issueArgs
if ($code -ne 0) { Exit-Ca 1 'ca.issue' ('msg="kunlun-secret tls-cert issue-server failed" exit={0}' -f $code) }

# ---------------------------------------------------------------- checks
$ca = Get-Certificates $caPem
if ($null -eq $ca -or $ca.Count -ne 1) { Exit-Ca 1 'ca.check' ('msg="ca.pem must hold exactly one certificate" path="{0}"' -f $caPem) }
$ca = $ca[0]
$caNotAfter = Get-TimeText $ca.not_after
if (-not $ca.is_ca) { Exit-Ca 1 'ca.check' ('msg="ca.pem is not a CA certificate" path="{0}"' -f $caPem) }
if ($ServerOnly) {
    if (-not $ca.valid_now) { Exit-Ca 1 'ca.check' ('msg="the CA is not valid now" not_after={0}' -f $caNotAfter) }
}
else {
    if ($caNotAfter -cne $expectedNotAfter) {
        Exit-Ca 1 'ca.check' ('msg="the CA does not end at -NotAfter" not_after={0} expected={1}' -f $caNotAfter, $expectedNotAfter)
    }
    if ([string]$ca.subject -cne ('CN={0}' -f $name)) {
        Exit-Ca 1 'ca.check' ('msg="unexpected CA subject" subject="{0}" expected="CN={1}"' -f $ca.subject, $name)
    }
}

$chain = Get-Certificates $serverPem
if ($null -eq $chain -or $chain.Count -ne 2) {
    Exit-Ca 1 'ca.check' ('msg="server.pem must hold the server certificate followed by the CA certificate" path="{0}"' -f $serverPem)
}
$leaf = $chain[0]
$leafNotAfter = Get-TimeText $leaf.not_after
$leafSans = @($leaf.subject_alt_names | ForEach-Object { ([string]$_).ToLowerInvariant() })
$wantSans = @($sans | ForEach-Object { $_.ToLowerInvariant() })
if ($leaf.is_ca) { Exit-Ca 1 'ca.check' 'msg="the server certificate is marked as a CA"' }
if ([string]$leaf.issuer -cne [string]$ca.subject) {
    Exit-Ca 1 'ca.check' ('msg="the server certificate is not issued by the CA" issuer="{0}" ca="{1}"' -f $leaf.issuer, $ca.subject)
}
if ($leafNotAfter -cne $caNotAfter) {
    Exit-Ca 1 'ca.check' ('msg="the server certificate does not end with the CA" not_after={0} ca_not_after={1}' -f $leafNotAfter, $caNotAfter)
}
if (($leafSans -join ',') -cne ($wantSans -join ',')) {
    Exit-Ca 1 'ca.check' ('msg="the server certificate names differ from -San" sans="{0}" expected="{1}"' -f ($leafSans -join ','), ($wantSans -join ','))
}
if ([string]$chain[1].sha256_fingerprint -cne [string]$ca.sha256_fingerprint) {
    Exit-Ca 1 'ca.check' 'msg="server.pem does not end with the CA certificate of -OutDir"'
}

# ---------------------------------------------------------------- summary
$notAfterUtc = [DateTime]::ParseExact($caNotAfter, $UtcFormat, $Invariant, [System.Globalization.DateTimeStyles]'AssumeUniversal, AdjustToUniversal')
$notAfterLocal = (New-Object System.DateTimeOffset -ArgumentList $notAfterUtc).ToOffset($DateOffset).ToString('yyyy-MM-dd HH:mm:ss zzz', $Invariant)
Write-KLog 'INFO' 'ca.check' ('ca="{0}" ca_sha256={1} not_after={2} local="{3}"' -f $ca.subject, $ca.sha256_fingerprint, $caNotAfter, $notAfterLocal)
Write-KLog 'INFO' 'ca.check' ('server="{0}" server_sha256={1} sans="{2}" not_after={3}' -f $leaf.subject, $leaf.sha256_fingerprint, ($leafSans -join ','), $leafNotAfter)
Write-KLog 'INFO' 'ca.done' ('mode={0} ca_pem="{1}" server_pem="{2}" server_key="{3}"' -f $mode, $caPem, $serverPem, $serverKey)

$steps = @(
    '',
    'Next steps:',
    ('  1. Copy server.pem and server.key of {0} to the gateway host (KUNLUN_TLS_CERT and' -f $serverFull),
    '     KUNLUN_TLS_KEY in its .env; server.key mode 0640 or 0600), keeping the old files until the new ones work.',
    '  2. Restart the gateway outside trading hours and check that its startup log shows',
    ('     not_after={0}.' -f $caNotAfter)
)
if ($ServerOnly) {
    $steps += @(
        '  3. Clients keep their ca.pem; nothing has to be rebuilt or resent.'
    )
}
else {
    $steps += @(
        ('  3. Hand out {0} to clients (App packages, kunlun-cli --ca) when the gateway switches to' -f $caPem),
        '     this CA; clients with another CA stop connecting at that moment.',
        ('  4. Back up {0}: encrypt it (for example 7-Zip, AES-256, password in a password manager)' -f $caKey),
        '     and store it on a second offline medium. Never put ca.key on a server, a build machine,',
        '     a package or a synced folder.'
    )
}
$steps += @(
    ('  Clients stop connecting at {0} ({1}), when the server certificate expires.' -f $caNotAfter, $notAfterLocal)
)
foreach ($line in $steps) { Write-Host $line }
exit 0
