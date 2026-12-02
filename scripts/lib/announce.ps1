# announce: system announcements from the Windows dev scripts, aligned with scripts/lib/announce.sh.
#
# Announcements are created only on the host of kunlun-system, with `kunlun-system announce` over its
# loopback administration interface (127.0.0.1:7779): on this machine for a local cluster
# (stop-all.ps1 -Announce), or over ssh on the kunlun-system host (announce.ps1, publish-update.ps1
# -Announce), where ConvertTo-KunlunAnnounceRemoteCommand builds the command.
#
# Nothing here ever holds up a stop: a kunlun-system that does not answer, a missing binary, or a send
# that fails only logs a warning.
#
# Environment:
#   KUNLUN_ANNOUNCE_LEAD_S  seconds between the announcement and the stop (default 5)
#   KUNLUN_OPERATOR         name kept in the announcement's audit trail (default: the Windows user name)
#
# Exit codes of `kunlun-system announce`: 0 done (a kunlun-dispatch acknowledged it, or the audience has
# no clients); 1 refused (the printed answer says why); 2 usage or connection error; 3 created, but no
# kunlun-dispatch acknowledged it within --wait. Codes of the checks around it: 90 kunlun-system does not
# answer, 91 no kunlun-system binary, 92 no repository on the remote host, 127 the executable (the CLI
# or ssh) cannot run, 255 the ssh connection failed.
#
# Usage:
#   . (Join-Path $RepoRoot 'scripts\lib\klog.ps1')
#   . (Join-Path $RepoRoot 'scripts\lib\announce.ps1')
#   Send-KunlunAnnounceBeforeStop -Exe (Resolve-KunlunSystemExe -RepoRoot $RepoRoot) -Minutes 5

# Seconds between the announcement and the stop: KUNLUN_ANNOUNCE_LEAD_S when it is a whole number, else 5
function Get-KunlunAnnounceLead {
    $raw = $env:KUNLUN_ANNOUNCE_LEAD_S
    if ([string]::IsNullOrEmpty($raw)) { return 5 }
    if ($raw -match '^[0-9]{1,5}$') { return [int]$raw }
    Write-KLog 'WARN' 'dev.announce' ('msg="KUNLUN_ANNOUNCE_LEAD_S is not a whole number of seconds; using 5" value="{0}"' -f $raw)
    return 5
}

# Name kept in the audit trail: KUNLUN_OPERATOR, else the user name; '' when neither is known. Characters
# other than A-Z a-z 0-9 . _ @ - become _ (the name also travels in ssh command lines); at most 48.
function Get-KunlunAnnounceOperator {
    $op = $env:KUNLUN_OPERATOR
    if ([string]::IsNullOrEmpty($op)) { $op = $env:USERNAME }
    if ([string]::IsNullOrEmpty($op)) { $op = $env:USER }
    if ([string]::IsNullOrEmpty($op)) { return '' }
    $op = [regex]::Replace($op, '[^A-Za-z0-9._@-]', '_')
    if ($op.Length -gt 48) { $op = $op.Substring(0, 48) }
    return $op
}

# Request id naming this run, <prefix>-<UTC time>-<process id>, at most 36 characters
function Get-KunlunAnnounceRequestId {
    param([string]$Prefix = 'maint')
    $ts = [DateTime]::UtcNow.ToString("yyyyMMdd'T'HHmmss'Z'", [Globalization.CultureInfo]::InvariantCulture)
    $id = '{0}-{1}-{2}' -f $Prefix, $ts, $PID
    if ($id.Length -gt 36) { $id = $id.Substring(0, 36) }
    return $id
}

# The kunlun-system executable of a local cluster: <BinDir>\kunlun-system.exe when the cluster's bin
# directory is known (-BinDir, else <LogDir>\pids\bin-dir written by start-all.ps1), otherwise the
# release build, then the debug build, of the target directory ($env:CARGO_TARGET_DIR, else target\)
function Resolve-KunlunSystemExe {
    param([string]$RepoRoot, [string]$BinDir = '', [string]$LogDir = 'logs')
    if ([string]::IsNullOrEmpty($BinDir)) {
        $logFull = $LogDir
        if (-not [System.IO.Path]::IsPathRooted($logFull)) { $logFull = Join-Path $RepoRoot $logFull }
        $binDirFile = Join-Path (Join-Path $logFull 'pids') 'bin-dir'
        if (Test-Path -LiteralPath $binDirFile -PathType Leaf) {
            $BinDir = ([string](Get-Content -LiteralPath $binDirFile -TotalCount 1 -Encoding UTF8)).Trim()
        }
    }
    if (-not [string]::IsNullOrEmpty($BinDir)) {
        if (-not [System.IO.Path]::IsPathRooted($BinDir)) { $BinDir = Join-Path $RepoRoot $BinDir }
        return (Join-Path $BinDir 'kunlun-system.exe')
    }
    $target = $env:CARGO_TARGET_DIR
    if ([string]::IsNullOrEmpty($target)) { $target = Join-Path $RepoRoot 'target' }
    elseif (-not [System.IO.Path]::IsPathRooted($target)) { $target = Join-Path $RepoRoot $target }
    foreach ($buildProfile in @('release', 'debug')) {
        $exe = Join-Path (Join-Path $target $buildProfile) 'kunlun-system.exe'
        if (Test-Path -LiteralPath $exe -PathType Leaf) { return $exe }
    }
    return (Join-Path (Join-Path $target 'release') 'kunlun-system.exe')
}

# Whether the kunlun-system of this machine answers GET /health on 127.0.0.1:7779 (no proxy, 2 s)
function Test-KunlunSystemHealth {
    $req = [System.Net.HttpWebRequest]::Create('http://127.0.0.1:7779/health')
    $req.Method = 'GET'
    $req.Proxy = $null
    $req.Timeout = 2000
    $req.ReadWriteTimeout = 2000
    try {
        $resp = $req.GetResponse()
        $ok = ([int]$resp.StatusCode -eq 200)
        $resp.Close()
        return $ok
    }
    catch { return $false }
}

# Arguments of `kunlun-system announce send`: --param for each name=value of -Params, --minutes only
# above 0 (0 is an instant notice), the operator, the request id, and a wait of up to 3 s for
# kunlun-dispatch's acknowledgment
function New-KunlunAnnounceSendArgs {
    param([string]$Code, [string[]]$Params = @(), [int]$Minutes = 0, [switch]$UntilRestart, [string]$Audience = 'all', [string]$RequestId = '')
    $a = @('announce', 'send', '--code', $Code)
    foreach ($p in $Params) { $a += @('--param', $p) }
    if ($Minutes -gt 0) { $a += @('--minutes', [string]$Minutes) }
    if ($UntilRestart) { $a += '--until-restart' }
    $a += @('--audience', $Audience)
    $op = Get-KunlunAnnounceOperator
    if ($op) { $a += @('--operator', $op) }
    if ($RequestId) { $a += @('--request-id', $RequestId) }
    $a += @('--wait', '3')
    return , $a
}

# A value as one single-quoted word of a POSIX shell command
function Format-KunlunShellWord {
    param([string]$Value)
    return ("'" + $Value.Replace("'", "'\''") + "'")
}

# The shell command that runs `kunlun-system announce` over ssh on the kunlun-system host, in the
# repository <Repo> (relative to the ssh user's home): exit 92 without the repository, 90 when
# kunlun-system does not answer on 127.0.0.1:7779 there, 91 without target/release/kunlun-system,
# otherwise the CLI's own exit code. It holds single quotes only, never double quotes, which ssh
# command lines from Windows would mangle.
function ConvertTo-KunlunAnnounceRemoteCommand {
    param([string]$Repo, [string[]]$CliArgs)
    $words = @($CliArgs | ForEach-Object { Format-KunlunShellWord $_ })
    $checks = 'cd {0} 2>/dev/null || exit 92; curl -fsS --max-time 2 http://127.0.0.1:7779/health >/dev/null 2>&1 || exit 90; test -x target/release/kunlun-system || exit 91' -f (Format-KunlunShellWord $Repo)
    return ('{0}; target/release/kunlun-system {1}' -f $checks, ($words -join ' '))
}

# Whether an exit code comes from the CLI itself rather than from a check that kept it from running
function Test-KunlunAnnounceRan {
    param([int]$Code)
    return (@(90, 91, 92, 127, 255) -notcontains $Code)
}

# Runs an executable (the CLI, or ssh) with its output on the console, read as UTF-8; returns the exit
# code, 127 when it cannot run
function Invoke-KunlunAnnounceExe {
    param([string]$Exe, [string[]]$Arguments)
    $ErrorActionPreference = 'Continue'
    $saved = $null
    try {
        $saved = [Console]::OutputEncoding
        [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding -ArgumentList $false
    }
    catch { $saved = $null }
    try {
        & $Exe @Arguments | Out-Host
        return [int]$LASTEXITCODE
    }
    catch {
        Write-KLog 'WARN' 'dev.announce' ('msg="cannot run {0}: {1}"' -f $Exe, $_.Exception.Message)
        return 127
    }
    finally {
        if ($null -ne $saved) { try { [Console]::OutputEncoding = $saved } catch { } }
    }
}

# Logs the outcome of one `kunlun-system announce` command; -Note follows a failure, -Where names the
# host it ran on
function Write-KunlunAnnounceResult {
    param([string]$Namespace = 'dev.announce', [string]$Step, [int]$Code, [string]$Note = '', [string]$Where = 'this host')
    if ($Code -eq 0) {
        Write-KLog 'INFO' $Namespace ('step={0} result=done' -f $Step)
        return
    }
    $msg = switch ($Code) {
        1 { 'refused by kunlun-system (its answer is above; 404: it has no announcements)' }
        2 { 'usage or connection error' }
        3 { 'created, but no kunlun-dispatch acknowledged it in time; a dispatch that subscribes later still gets it while it lasts' }
        90 { 'kunlun-system does not answer on 127.0.0.1:7779 of {0}; skipped' -f $Where }
        91 { 'kunlun-system binary not found on {0}; skipped' -f $Where }
        92 { 'repository not found on {0}; skipped' -f $Where }
        127 { 'the command could not run; skipped' }
        255 { 'ssh to {0} failed; skipped' -f $Where }
        default { 'kunlun-system announce failed' }
    }
    $line = 'step={0} exit={1} msg="{2}"' -f $Step, $Code, $msg
    if ($Note) { $line += (' next="{0}"' -f $Note) }
    Write-KLog 'WARN' $Namespace $line
}

# Announces a maintenance to every client and manager before a local cluster stops: <Code> (default
# maintenance_upgrade, a maintenance code whose only parameter is minutes) with the expected <Minutes>
# as its parameter, shown for <Minutes> and ended by kunlun-system's next start (--until-restart);
# waits up to 3 s for kunlun-dispatch to acknowledge it, then for the lead, so the clients see it
# before their connections close. Skipped without a wait when kunlun-system does not answer or <Exe>
# is missing.
function Send-KunlunAnnounceBeforeStop {
    param([string]$Exe, [int]$Minutes, [string]$Code = 'maintenance_upgrade')
    $lead = Get-KunlunAnnounceLead
    if (-not (Test-KunlunSystemHealth)) {
        Write-KunlunAnnounceResult -Step 'before_stop' -Code 90
        return
    }
    if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) {
        Write-KLog 'WARN' 'dev.announce' ('step=before_stop msg="kunlun-system binary not found; skipped" path="{0}"' -f $Exe)
        return
    }
    $requestId = Get-KunlunAnnounceRequestId -Prefix 'maint'
    $cliArgs = New-KunlunAnnounceSendArgs -Code $Code -Params @('minutes=' + $Minutes) -Minutes $Minutes -UntilRestart -RequestId $requestId
    Write-KLog 'INFO' 'dev.announce' ('step=before_stop code={0} minutes={1} operator={2} request_id={3}' -f $Code, $Minutes, (Get-KunlunAnnounceOperator), $requestId)
    $rc = Invoke-KunlunAnnounceExe -Exe $Exe -Arguments $cliArgs
    Write-KunlunAnnounceResult -Step 'before_stop' -Code $rc -Note 'stopping anyway'
    Write-KLog 'INFO' 'dev.announce' ('step=lead wait.s={0}' -f $lead)
    Start-Sleep -Seconds $lead
}
