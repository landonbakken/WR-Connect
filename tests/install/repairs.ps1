# Stopping at bad moments, and installing over something that is there already.
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\guard.ps1"
. "$PSScriptRoot\machine.ps1"

# After any repair: this version alone runs, and everything is set up as after an install.
function Assert-Repaired([string]$Version, [int]$Mark) {
    [void](Wait-Running $Version 60 $Mark)
    Assert-Service
    Assert-Permissions $ProgramFolder $true
    Assert-Permissions $DataFolder $false
    $Hash = (Get-FileHash "$Programs\fast\host-$Version.exe").Hash
    Assert-Equal (Get-FileHash "$ProgramFolder\versions\$Version\wr-connect-host.exe").Hash $Hash 'The hash of the host'
    Assert-Equal ([IO.File]::ReadAllText("$ProgramFolder\versions\$Version\host.sha256")) $Hash.ToLower() 'The hash file'
}

$Code = Invoke-Checks 'Stops and repairs' {
    Initialize-Install

    Invoke-Check 'stop during a download, within 30 seconds' {
        Set-ServerMode 'stall wr-connect-host.exe'
        Publish-Program '0.1.1' "$Programs\fast\host-0.1.1.exe"
        [void](Wait-Until 'the download' 40 { @(Get-Downloads '0.1.1').Count -and @(& $Place.Helpers).Count })
        $Mark = Get-LogMark
        Stop-Keeper 30
        [void](Wait-Log $Mark (Get-Text ServiceStopped) 1)
        Set-ServerMode
        Start-Keeper
        [void](Wait-Running '0.1.1' 60 $Mark)
        Assert-NoLeftovers
    }
    Invoke-Check 'stop with a host that ignores it, within 30 seconds' {
        $Mark = Get-LogMark
        Publish-StandIn '0.2.0' ignores-stop
        [void](Wait-Running '0.2.0' 60 $Mark)
        Stop-Keeper 30
        Assert-Equal (Get-LogCount $Mark (Get-Text StoppedLate '0.2.0')) 1 'The number of late stops'
        Assert-Equal (Get-FailureCount $Mark '0.2.0') 0 'The number of failures'
        Assert-Equal (Get-State).attempts 0 'attempts'
        $Mark = Get-LogMark
        Start-Keeper
        [void](Wait-Running '0.2.0' 30 $Mark)
    }
    Invoke-Check 'update away from a host that ignores the stop' {
        $Mark = Get-LogMark
        Publish-StandIn '0.2.1' good
        [void](Wait-Running '0.2.1' 60 $Mark)
        Assert-Equal (Get-LogCount $Mark (Get-Text StoppedLate '0.2.0')) 1 'The number of late stops'
    }
    # Otherwise the keeper would install 0.2.1 again after every repair.
    Publish-Program '0.1.0' "$Programs\fast\host-0.1.0.exe"
    Invoke-Check 'repair over a newer, running version: the installed one is this one' {
        $Mark = Get-LogMark
        [void](Install-Host)
        Assert-Repaired '0.1.0' $Mark
        Assert-Equal "$(Get-ChildItem "$ProgramFolder\versions")" '0.1.0' 'The versions'
    }
    Invoke-Check 'repair over the same running version' {
        $Old = (& $Place.Keeper).Id
        $Mark = Get-LogMark
        [void](Install-Host)
        Assert-Repaired '0.1.0' $Mark
        Assert-That ((& $Place.Keeper).Id -ne $Old) 'The keeper was not started afresh.'
    }
    Invoke-Check 'repair of a damaged host' {
        Stop-Keeper
        [IO.File]::WriteAllText("$ProgramFolder\versions\0.1.0\wr-connect-host.exe", 'damaged')
        $Mark = Get-LogMark
        [void](Install-Host)
        Assert-Repaired '0.1.0' $Mark
    }
    Invoke-Check 'repair from the installed copy itself' {
        $Mark = Get-LogMark
        $Done = Invoke-Program "$ProgramFolder\versions\0.1.0\wr-connect-host.exe" 'install --silent' -Seconds 240
        Assert-Equal $Done.Code 0 'The exit code'
        Assert-Repaired '0.1.0' $Mark
    }
    Invoke-Check 'repair over a keeper that crashes again and again' {
        Stop-Keeper
        Copy-Item (New-StandIn crashing-keeper) $KeeperExe
        $Began = Get-Date
        [void](Invoke-Program sc.exe 'start WR-Connect')
        # Windows restarts it after 5, 5 and then 30 seconds, and cannot be told to stop waiting.
        [void](Wait-Until 'three crashes' 90 { @(Get-KeeperEvents $Began | Where-Object Id -eq 7031).Count -ge 3 })
        $Mark = Get-LogMark
        $Done = Install-Host
        Write-Note "      The repair took $([int]$Done.Seconds) seconds."
        Assert-Repaired '0.1.0' $Mark
        $After = Get-Date
        Start-Sleep 40
        Assert-Equal @(Get-KeeperEvents $After | Where-Object Id -in 7031, 7034).Count 0 'The number of later crashes'
    }
    Invoke-Check 'recovery settings that a power cut left empty come back by themselves' {
        [void](Invoke-Program sc.exe 'failure WR-Connect reset= 0 actions= ""')
        Assert-That (-not (Test-Recovery)) 'The settings could not be emptied, so this shows nothing.'
        Stop-Keeper
        Start-Keeper
        [void](Wait-Until 'the settings to be right' 15 { Test-Recovery })
        $Old = & $Place.Keeper
        (Get-Process -Id $Old.Id).Kill()
        [void](Wait-Until 'Windows to restart the keeper' 60 { & $Place.Keeper | Where-Object { $_.Id -ne $Old.Id } })
    }
    Invoke-Check 'an installer that cannot finish starts the earlier install again' {
        [void](Wait-Running '0.1.0' 30)
        # The keeper can still run, but not be replaced.
        $Held = [IO.File]::Open($KeeperExe, 'Open', 'Read', 'Read')
        $Mark = Get-LogMark
        try {
            $Done = Invoke-Program "$Programs\fast\host-0.1.1.exe" 'install --silent' -Seconds 240
        } finally { $Held.Dispose() }
        Assert-Equal $Done.Code 1 'The exit code'
        Assert-That $Done.Text.Contains('The earlier install was started again.') 'It does not say so.'
        Assert-Repaired '0.1.0' $Mark
    }
    Invoke-Check 'install a newer version over it' {
        $Mark = Get-LogMark
        [void](Install-Host '0.1.1')
        Assert-Repaired '0.1.1' $Mark
        Assert-Equal "$(Get-ChildItem "$ProgramFolder\versions" | Sort-Object Name)" '0.1.0 0.1.1' 'The versions'
    }
    Invoke-Check 'uninstall' { [void](Uninstall-Host) }
}
exit $Code
