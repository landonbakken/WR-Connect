# Bad releases: crash, hang, never ready, two in a row.
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\guard.ps1"
. "$PSScriptRoot\machine.ps1"
. "$PSScriptRoot\cases.ps1"

$Code = Invoke-Checks 'Rollbacks' {
    Initialize-Install
    Test-Rollbacks
}
exit $Code
