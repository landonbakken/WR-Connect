# One run with the times that the owner's PC will have: ready within 2 minutes, healthy after 5,
# a check every 15. Takes about 22 minutes.
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\guard.ps1"
. "$PSScriptRoot\machine.ps1"

function Get-SecondsBetween([string]$From, [string]$To) {
    $Seconds = [int]((Get-LogTime $To) - (Get-LogTime $From)).TotalSeconds
    Write-Note "      $Seconds seconds from '$From' to '$To'"
    $Seconds
}

$Code = Invoke-Checks 'The real times' {
    Invoke-Check 'set up: the first check finds a release that crashes' -Vital {
        Add-TestTrust
        Start-UpdateServer
        Publish-StandIn '0.1.1' crash-at-start
        [void](Install-Host '0.1.0' real)
    }
    $script:Bad = $null
    Invoke-Check 'it is rolled back after three failures, 10 seconds apart' -Vital {
        $script:Bad = Wait-Log 0 (Get-Text Installed '0.1.1') 60
        [void](Wait-Log 0 (Get-Text Switching '0.1.0') 90)
        [void](Wait-Running '0.1.0' 60)
        $Times = @(Get-LogLines | Where-Object { $_.Contains((Get-Text Started '0.1.1')) })
        Assert-Equal $Times.Count 3 'The number of starts'
        foreach ($Next in 1, 2) {
            $Gap = Get-SecondsBetween $Times[$Next - 1] $Times[$Next]
            Assert-That ($Gap -ge 9 -and $Gap -le 20) "The gap is $Gap seconds."
        }
        Assert-Equal (Get-State).rolled_back.version '0.1.1' 'rolled_back'
    }
    Publish-Program '0.1.2' "$Programs\real\host-0.1.2.exe"
    Invoke-Check '0.1.0 is proven after 5 minutes' {
        # From its last start: the first one was before the update.
        $Works = Wait-Log 0 (Get-Text Works '0.1.0') 360
        $Ready = Get-LogLines | Where-Object { $_.Contains((Get-Text Ready '0.1.0')) } | Select-Object -Last 1
        $Gap = Get-SecondsBetween $Ready $Works
        Assert-That ($Gap -ge 298 -and $Gap -le 310) "It took $Gap seconds."
    }
    Invoke-Check 'the next check, 15 minutes after the last, installs the real 0.1.2' {
        $Good = Wait-Log 0 (Get-Text Installed '0.1.2') 900
        $Gap = Get-SecondsBetween $script:Bad $Good
        Assert-That ($Gap -ge 895 -and $Gap -le 960) "It took $Gap seconds."
        [void](Wait-Running '0.1.2' 60)
        Assert-State '0.1.2' '0.1.0' '0.1.0'
    }
    Invoke-Check '0.1.2 is proven after 5 minutes, and the bad version is deleted' {
        [void](Wait-Log 0 (Get-Text Works '0.1.2') 330)
        [void](Wait-Until 'version 0.1.1 to be deleted' 10 { -not (Test-Path "$ProgramFolder\versions\0.1.1") })
        Assert-State '0.1.2' '0.1.0' '0.1.2'
        Assert-Equal @(Get-Hosts).Count 1 'The number of hosts'
        Assert-Equal @(Get-KeeperEvents | Where-Object Id -in 7031, 7034).Count 0 'The number of crashes of the keeper'
    }
    Invoke-Check 'uninstall' { [void](Uninstall-Host) }
}
exit $Code
