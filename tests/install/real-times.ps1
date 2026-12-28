# One run with the times that the owner's PC will have: ready within 2 minutes, healthy after 5,
# a check every minute. Takes about 14 minutes.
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
    Invoke-Check 'it is rolled back after three failures, with waits of 3 and 17 seconds' -Vital {
        [void](Wait-Log 0 (Get-Text Installed '0.1.1') 60)
        [void](Wait-Log 0 (Get-Text Switching '0.1.0') 90)
        [void](Wait-Running '0.1.0' 60)
        $Times = @(Get-LogLines | Where-Object { $_.Contains((Get-Text Started '0.1.1')) })
        Assert-Equal $Times.Count 3 'The number of starts'
        foreach ($Next in 1, 2) {
            $Gap = Get-SecondsBetween $Times[$Next - 1] $Times[$Next]
            $Least = (2, 16)[$Next - 1]
            Assert-That ($Gap -ge $Least -and $Gap -le $Least + 11) "The gap is $Gap seconds."
        }
        Assert-Equal (Get-State).rolled_back.version '0.1.1' 'rolled_back'
    }
    Invoke-Check '0.1.0 is proven after 5 minutes' {
        # From its last start: the first one was before the update.
        $Works = Wait-Log 0 (Get-Text Works '0.1.0') 360
        $Ready = Get-LogLines | Where-Object { $_.Contains((Get-Text Ready '0.1.0')) } | Select-Object -Last 1
        $Gap = Get-SecondsBetween $Ready $Works
        Assert-That ($Gap -ge 298 -and $Gap -le 310) "It took $Gap seconds."
    }
    Publish-Program '0.1.2' "$Programs\real\host-0.1.2.exe"
    Invoke-Check 'the next check, within a minute, installs the real 0.1.2' {
        [void](Wait-Log 0 (Get-Text Installed '0.1.2') 90)
        [void](Wait-Running '0.1.2' 60)
        Assert-State '0.1.2' '0.1.0' '0.1.0'
    }
    Invoke-Check '0.1.2 is proven after 5 minutes, and the bad version is deleted' {
        [void](Wait-Log 0 (Get-Text Works '0.1.2') 330)
        [void](Wait-Until 'version 0.1.1 to be deleted' 10 { -not (Test-Path "$ProgramFolder\versions\0.1.1") })
        Assert-State '0.1.2' '0.1.0' '0.1.2'
        Assert-Equal @(Get-Mains).Count 1 'The number of hosts'
        Assert-Equal @(Get-KeeperEvents | Where-Object Id -in 7031, 7034).Count 0 'The number of crashes of the keeper'
    }
    Invoke-Check 'uninstall' { [void](Uninstall-Host) }
}
exit $Code
