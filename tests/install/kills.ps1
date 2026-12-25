# The keeper is killed at many moments of an update, and its files are damaged, locked or deleted.
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\guard.ps1"
. "$PSScriptRoot\machine.ps1"
. "$PSScriptRoot\cases.ps1"

$Code = Invoke-Checks 'Killed keeper and damaged files' {
    Initialize-Install
    Test-Kills
    Invoke-Check 'Windows saw every kill and restarted the service' {
        $Events = @(Get-KeeperEvents | Where-Object Id -eq 7031)
        Assert-That ($Events.Count -ge 8) "Windows reports only $($Events.Count) crashes."
        Assert-Service
    }
    Test-StateProblems
}
exit $Code
