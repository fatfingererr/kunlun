<#
.SYNOPSIS
    Sends, ends or lists system announcements of a kunlun-system from Windows (PowerShell 5.1+).

.DESCRIPTION
    Announcements are created only on the host of kunlun-system, with kunlun-system announce over its
    loopback administration interface (127.0.0.1:7779). A target of the release settings
    (scripts\dev\release.local.ps1, described in scripts\lib\release-local.ps1) logs in to its SshHost over ssh
    and runs <Repo>/target/release/kunlun-system there; -Target local runs kunlun-system.exe of the local cluster
    (the bin directory start-all.ps1 recorded, else target\release, else target\debug).

    Its main use is a restart of the gateway host of the two-host layout, whose services include no
    kunlun-system (prod stands for the target of the proxy host):

      1. gateway host: scripts/dev/prepare-host.sh gateway                       update and build; the services
                                                                                 keep running
      2. here:         .\scripts\dev\announce.ps1 -Target prod -Minutes 5         maintenance notice, then the lead
      3. gateway host: scripts/dev/start-gateway-host.sh --no-update --no-build   stop and start
      4. here:         .\scripts\dev\announce.ps1 -Target prod -Done              once its ports listen

    Without step 4 the notice expires after its minutes and the Apps hide it by themselves.

    One action per run:

      send (default)  announce send --code <Code> [--param <name=value>]... [--minutes <Minutes>]
                      [--until-restart] --audience all --operator <operator> --request-id <id> --wait 3,
                      then the lead ($env:KUNLUN_ANNOUNCE_LEAD_S, default 5 s), so that a stop which follows
                      comes after the clients saw the notice. maintenance_upgrade (or 1001) gets
                      minutes=<Minutes> as its parameter unless -Param names minutes. -Minutes 0 sends an
                      instant notice, which reaches only the clients online at that moment.
      -Done           announce end --category maintenance, then announce send --code maintenance_done
                      --minutes 10 --audience all
      -End <id>       announce end <id>
      -List           announce list (with -All: announce list --all)

    The operator ($env:KUNLUN_OPERATOR, else the Windows user name) is kept in the announcement's audit
    trail. A kunlun-system that does not answer, a missing binary or repository, a failed ssh connection,
    or a refused command only logs a warning; the lead follows every send that reached the CLI.

    Exit codes: 0 every command succeeded; 1 one did not (the warnings say why); 2 invalid options.

.PARAMETER Target
    Required: local (this machine) or the name of a target of the release settings, reached over ssh.

.PARAMETER Code
    Sending: the announcement code, a slug or its number (default maintenance_upgrade); kunlun-system
    announce catalog lists them.

.PARAMETER Minutes
    Sending: how long the notice lasts, 0 (instant) to 10080 (default 5).

.PARAMETER Param
    Sending: the code's parameters as name=value, comma-separated or repeated (for example
    -Param at=16:00,minutes=5).

.PARAMETER UntilRestart
    Sending: the notice ends when kunlun-system starts again; only for a restart of the kunlun-system host.

.PARAMETER End
    Ends the announcement with this id.

.PARAMETER Done
    Ends every maintenance notice in force and announces maintenance_done for 10 minutes.

.PARAMETER List
    Lists the announcements in force and scheduled.

.PARAMETER All
    With -List: also the ended and expired ones kunlun-system still keeps.

.PARAMETER DryRun
    Prints the commands instead of running them.

.PARAMETER Help
    Shows this help (also -h or --help).

.PARAMETER ExtraArgs
    Receives --help; any other unrecognized argument stops the script with exit code 2.

.EXAMPLE
    .\scripts\dev\announce.ps1 -Target prod -Minutes 5

.EXAMPLE
    .\scripts\dev\announce.ps1 -Target prod -Done

.EXAMPLE
    .\scripts\dev\announce.ps1 -Target prod -Code maintenance_restart -Param at=16:00,minutes=5 -Minutes 0

.EXAMPLE
    .\scripts\dev\announce.ps1 -Target local -List -All
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string]$Target = '',
    [string]$Code = 'maintenance_upgrade',
    [int]$Minutes = 5,
    [string[]]$Param = @(),
    [switch]$UntilRestart,
    [string]$End = '',
    [switch]$Done,
    [switch]$List,
    [switch]$All,
    [switch]$DryRun,
    [Alias('h')][switch]$Help,
    [Parameter(ValueFromRemainingArguments = $true, DontShow = $true)][string[]]$ExtraArgs
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
. (Join-Path $RepoRoot 'scripts\lib\klog.ps1')
. (Join-Path $RepoRoot 'scripts\lib\announce.ps1')
. (Join-Path $RepoRoot 'scripts\lib\release-local.ps1')

# ---------------------------------------------------------------- environments
# Targets: one row per environment whose kunlun-system takes announcements: local, and the targets of the
# release settings.
#   Transport  ssh: the CLI runs on SshHost in Repo (relative to the ssh user's home); local: this machine
$AnnounceTargets = [ordered]@{ 'local' = @{ Transport = 'local'; SshHost = ''; Repo = '' } }
try {
    $releaseTargets = Get-KunlunReleaseTargets (Get-KunlunReleaseLocal -RepoRoot $RepoRoot)
}
catch {
    Write-KLog 'ERROR' 'dev.announce' ('msg="{0}"' -f $_.Exception.Message)
    exit 2
}
foreach ($name in @($releaseTargets.Keys)) { $AnnounceTargets[$name] = $releaseTargets[$name] }
# ssh never asks for a password or a host key here, the same options as publish-update.ps1
$SshOptions = @('-o', 'BatchMode=yes', '-o', 'ConnectTimeout=20', '-o', 'ServerAliveInterval=30')
$Ns = 'dev.announce'

# ---------------------------------------------------------------- helpers
function Exit-Usage {
    param([string]$Message)
    Write-KLog 'ERROR' 'dev.announce' ('msg="{0}"' -f $Message)
    exit 2
}

# Comma-separated values of a parameter: powershell -File passes "a,b" as one string
function Split-List {
    param([string[]]$Values)
    $out = @()
    foreach ($v in $Values) {
        foreach ($part in ([string]$v).Split(',')) {
            $p = $part.Trim()
            if ($p) { $out += $p }
        }
    }
    return , $out
}

# One argument as it would be typed
function Format-Arg {
    param([string]$Arg)
    if ($Arg -eq '' -or $Arg -match '[\s;&|<>(){}$`'',"]') { return '"' + $Arg.Replace('"', '`"') + '"' }
    return $Arg
}

# Runs one kunlun-system announce command on the target; returns its exit code (0 under -DryRun)
function Invoke-TargetAnnounce {
    param([string[]]$CliArgs)
    if ($script:T.Transport -eq 'ssh') {
        $exe = 'ssh'
        $arguments = $SshOptions + @($script:T.SshHost, (ConvertTo-KunlunAnnounceRemoteCommand -Repo $script:T.Repo -CliArgs $CliArgs))
    }
    else {
        $exe = $script:LocalExe
        $arguments = $CliArgs
    }
    if ($DryRun) {
        Write-Host ('  dry-run> {0} {1}' -f (Format-Arg $exe), (($arguments | ForEach-Object { Format-Arg $_ }) -join ' ')) -ForegroundColor Cyan
        return 0
    }
    if ($script:T.Transport -ne 'ssh') {
        if (-not (Test-KunlunSystemHealth)) { return 90 }
        if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
            Write-KLog 'WARN' $Ns ('msg="kunlun-system binary not found" path="{0}"' -f $exe)
            return 91
        }
    }
    return (Invoke-KunlunAnnounceExe -Exe $exe -Arguments $arguments)
}

# Logs the outcome of one command and counts a failure
function Complete-Step {
    param([string]$Step, [int]$Rc, [string]$Note = '')
    if ($DryRun) { return }
    Write-KunlunAnnounceResult -Namespace $Ns -Step $Step -Code $Rc -Note $Note -Where $script:Where
    if ($Rc -ne 0) { $script:Failed++ }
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
if ($unknown.Count -gt 0) { Exit-Usage ('unknown argument: {0}; see -Help' -f ($unknown -join ' ')) }
if (-not $Target) { Exit-Usage ('-Target is required: local, or a target of the release settings ({0})' -f (Format-KunlunReleaseTargetNames $AnnounceTargets)) }
if (-not $AnnounceTargets.Contains($Target)) { Exit-Usage ('unknown -Target {0}; targets: local, {1}' -f $Target, (Format-KunlunReleaseTargetNames $AnnounceTargets)) }

$actions = @()
if ($Done) { $actions += '-Done' }
if ($End) { $actions += '-End' }
if ($List) { $actions += '-List' }
if ($actions.Count -gt 1) { Exit-Usage ('pass one of -Done, -End, -List (or none of them to send), not {0}' -f ($actions -join ' and ')) }
$sendOnly = @(@('Code', 'Minutes', 'Param', 'UntilRestart') | Where-Object { $PSBoundParameters.ContainsKey($_) } | ForEach-Object { '-' + $_ })
if ($actions.Count -eq 1 -and $sendOnly.Count -gt 0) { Exit-Usage ('only when sending, not with {0}: {1}' -f $actions[0], ($sendOnly -join ', ')) }
if ($All -and -not $List) { Exit-Usage '-All belongs to -List' }
if ($End -and $End -cnotmatch '^[1-9][0-9]{0,18}\z') { Exit-Usage ('-End takes the id of an announcement (-List shows them); got {0}' -f $End) }
if ($Code -cnotmatch '^([a-z][a-z0-9_]{0,47}|[1-9][0-9]{3})\z') { Exit-Usage ('-Code takes a slug such as maintenance_upgrade or a number such as 1001; got {0}' -f $Code) }
if ($Minutes -lt 0 -or $Minutes -gt 10080) { Exit-Usage ('-Minutes takes 0 (instant) to 10080; got {0}' -f $Minutes) }
$params = Split-List $Param
foreach ($p in $params) {
    if ($p -cnotmatch '^[a-z][a-z0-9_]{0,31}=[A-Za-z0-9:._+-]{1,64}\z') {
        Exit-Usage ('-Param takes name=value with a value of A-Z a-z 0-9 : . _ + - (at most 64); got {0}' -f $p)
    }
}

$script:T = $AnnounceTargets[$Target]
$script:Where = 'this machine'
$script:LocalExe = ''
if ($script:T.Transport -eq 'ssh') {
    $script:Where = $script:T.SshHost
    if ($script:T.SshHost -cnotmatch '^[A-Za-z0-9._@-]+\z' -or $script:T.Repo -cnotmatch '^[A-Za-z0-9._/-]+\z') {
        Exit-Usage ('target {0} of the release settings has a host or repository with characters other than A-Z a-z 0-9 . _ / - @' -f $Target)
    }
}
else {
    $script:LocalExe = Resolve-KunlunSystemExe -RepoRoot $RepoRoot
}
$script:Failed = 0
$operator = Get-KunlunAnnounceOperator
$who = @()
if ($operator) { $who = @('--operator', $operator) }

# ---------------------------------------------------------------- run
if ($DryRun) { Write-KLog 'INFO' $Ns 'msg="dry run: commands are printed, nothing runs"' }

if ($List) {
    $cliArgs = @('announce', 'list')
    if ($All) { $cliArgs += '--all' }
    Write-KLog 'INFO' $Ns ('step=list target={0}' -f $Target)
    Complete-Step -Step 'list' -Rc (Invoke-TargetAnnounce -CliArgs $cliArgs)
}
elseif ($End) {
    Write-KLog 'INFO' $Ns ('step=end target={0} id={1} operator={2}' -f $Target, $End, $operator)
    Complete-Step -Step 'end' -Rc (Invoke-TargetAnnounce -CliArgs (@('announce', 'end', $End) + $who))
}
elseif ($Done) {
    Write-KLog 'INFO' $Ns ('step=end_maintenance target={0} category=maintenance operator={1}' -f $Target, $operator)
    $rc = Invoke-TargetAnnounce -CliArgs (@('announce', 'end', '--category', 'maintenance', '--reason', 'maintenance finished') + $who)
    Complete-Step -Step 'end_maintenance' -Rc $rc
    if (Test-KunlunAnnounceRan $rc) {
        Write-KLog 'INFO' $Ns ('step=done target={0} code=maintenance_done minutes=10 operator={1}' -f $Target, $operator)
        Complete-Step -Step 'done' -Rc (Invoke-TargetAnnounce -CliArgs (@('announce', 'send', '--code', 'maintenance_done', '--minutes', '10', '--audience', 'all') + $who))
    }
}
else {
    $sendParams = @($params)
    $named = @($sendParams | Where-Object { $_ -like 'minutes=*' })
    if (($Code -ceq 'maintenance_upgrade' -or $Code -ceq '1001') -and $Minutes -gt 0 -and $named.Count -eq 0) {
        $sendParams += ('minutes={0}' -f $Minutes)
    }
    $prefix = 'ann'
    if ($Code -clike 'maintenance_*' -or $Code -clike '1???') { $prefix = 'maint' }
    $requestId = Get-KunlunAnnounceRequestId -Prefix $prefix
    $cliArgs = New-KunlunAnnounceSendArgs -Code $Code -Params $sendParams -Minutes $Minutes -UntilRestart:$UntilRestart -RequestId $requestId
    Write-KLog 'INFO' $Ns ('step=send target={0} code={1} minutes={2} until_restart={3} operator={4} request_id={5}' -f $Target, $Code, $Minutes, ([bool]$UntilRestart).ToString().ToLowerInvariant(), $operator, $requestId)
    $rc = Invoke-TargetAnnounce -CliArgs $cliArgs
    Complete-Step -Step 'send' -Rc $rc
    if (Test-KunlunAnnounceRan $rc) {
        $lead = Get-KunlunAnnounceLead
        if ($DryRun) {
            Write-Host ('  dry-run> (waits the lead, {0} s)' -f $lead) -ForegroundColor Cyan
        }
        else {
            Write-KLog 'INFO' $Ns ('step=lead wait.s={0}' -f $lead)
            Start-Sleep -Seconds $lead
        }
    }
}

if ($script:Failed -gt 0) { exit 1 }
exit 0
