# klog: PowerShell single-line structured logging, aligned with scripts/lib/klog.sh and service tracing output.
#
#   YYYY-MM-DDTHH:MM:SS.ffffffZ  INFO dev.start: svc=order pid=48213 port=9999
#
# - Timestamps are always UTC and formatted with InvariantCulture, independent of regional settings.
# - Levels are INFO/WARN/ERROR, right-aligned to five columns.
#
# Usage:
#   . (Join-Path $PSScriptRoot '..\lib\klog.ps1')
#   Write-KLog 'INFO' 'dev.start' 'svc=order port=9999'

function Write-KLog {
    param(
        [Parameter(Mandatory = $true)][ValidateSet('INFO', 'WARN', 'ERROR')][string]$Level,
        [Parameter(Mandatory = $true)][string]$Namespace,
        [string]$Message = ''
    )
    $ts = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ss.ffffff', [Globalization.CultureInfo]::InvariantCulture)
    $line = '{0}Z {1,5} {2}: {3}' -f $ts, $Level, $Namespace, $Message
    switch ($Level) {
        'ERROR' { Write-Host $line -ForegroundColor Red }
        'WARN' { Write-Host $line -ForegroundColor Yellow }
        default { Write-Host $line }
    }
}
