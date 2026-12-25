# Releases and downloads that must be refused. Installs while the update server is down.
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\guard.ps1"
. "$PSScriptRoot\machine.ps1"
. "$PSScriptRoot\cases.ps1"

$Code = Invoke-Checks 'Refused updates' {
    Invoke-Check 'install while the update server is down' -Vital {
        [void](Install-Host)
        [void](Wait-Running '0.1.0' 60)
        [void](Wait-Log 0 (Get-Text Unreachable) 60)
    }
    Invoke-Check 'refused: a server whose certificate is not trusted' {
        $Mark = Get-LogMark
        Start-UpdateServer untrusted
        [void](Wait-Log $Mark (Get-Text Untrusted) 40)
    }
    Invoke-Check 'the test server starts, and the PC trusts it' -Vital { Add-TestTrust; Start-UpdateServer }
    Test-Refusals
}
exit $Code
