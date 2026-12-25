# Folders that belong to an ordinary user, and a keeper that gives up.
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\guard.ps1"
. "$PSScriptRoot\machine.ps1"

function Get-Owner([string]$Path) { (Get-Acl $Path).GetOwner([Security.Principal.SecurityIdentifier]).Value }

$Code = Invoke-Checks 'Folders of others, and the event log' {
    Initialize-Install
    New-TestUser
    $Spare = "$ProgramFolder\data"

    Invoke-Check 'a logs folder that belongs to a user is corrected' {
        Stop-Keeper
        Set-UserOwner "$DataFolder\logs"
        $Mark = Get-LogMark
        Start-Keeper
        [void](Wait-Running '0.1.0' 30 $Mark)
        [void](Wait-Log $Mark (Get-Text OwnerCorrected) 1)
        Assert-That ((Get-Owner "$DataFolder\logs") -in $TrustedOwners) 'It still belongs to the user.'
        Assert-That ((Get-Acl "$DataFolder\logs").Access.Count -eq 2) 'Others still have rights to it.'
    }
    Invoke-Check 'a data folder that belongs to a user is moved aside, and nothing in it is lost' {
        Stop-Keeper
        Set-UserOwner $DataFolder
        Start-Keeper
        # In a new log.
        [void](Wait-Running '0.1.0' 30)
        [void](Wait-Log 0 (Get-Text Renamed) 1)
        $Aside = @(Get-ChildItem "$env:ProgramData\WR-Connect.refused-*")
        Assert-Equal $Aside.Count 1 'The number of folders moved aside'
        Assert-That (Test-Path "$($Aside[0].FullName)\state.json") 'The old state.json is gone.'
        Assert-Permissions $DataFolder $false
    }
    Invoke-Check 'one that is also held open: a spare folder is used, and updates still work' {
        Stop-Keeper
        Set-UserOwner $DataFolder
        $Place.Held = [WrConnectTest.Native]::HoldFolder($DataFolder)
        $Place.Data = $Spare
        Start-Keeper
        [void](Wait-Running '0.1.0' 30)
        [void](Wait-Log 0 (Get-Text CannotMove) 1)
        [void](Wait-Log 0 (Get-Text UsedForNow) 1)
        Publish-StandIn '0.2.0' good
        [void](Wait-Running '0.2.0' 60)
        Assert-Permissions $ProgramFolder $true
    }
    Invoke-Check 'once it is free, the usual folder is used again' {
        if ($Place.ContainsKey('Held')) { $Place.Held.Dispose() }
        Stop-Keeper
        $Place.Data = $DataFolder
        Start-Keeper
        [void](Wait-Running '0.2.0' 30)
        Assert-That (-not (Test-Path "$Spare\state.json")) 'The spare state.json is still there.'
        Assert-Equal @(Get-ChildItem "$env:ProgramData\WR-Connect.refused-*").Count 2 'The number of folders moved aside'
        Assert-Permissions $DataFolder $false
    }
    $Place.Data = $DataFolder
    Invoke-Check 'a link in the place of the data folder is not followed' {
        Stop-Keeper
        $Target = "$Out\link-target"
        [void](New-Item -ItemType Directory $Target)
        Move-Item $DataFolder "$DataFolder.kept"
        & cmd.exe /c mklink /J $DataFolder $Target
        # Without the link, everything below would pass too.
        Assert-That ((Get-Item -Force $DataFolder).LinkType -eq 'Junction') 'The link could not be made.'
        Start-Keeper
        [void](Wait-Running '0.2.0' 30)
        Assert-Equal @(Get-ChildItem $Target).Count 0 'The number of files behind the link'
        Assert-Permissions $DataFolder $false
    }
    Invoke-Check 'the installer refuses a link in its folders, and the old install keeps running' {
        $Link = "$ProgramFolder\versions\9.9.9"
        & cmd.exe /c mklink /J $Link "$Out\link-target"
        $Keeper = (& $Place.Keeper).Id
        $Done = Invoke-Program "$Programs\fast\host-0.1.0.exe" 'install --silent' -Seconds 240
        # Removes the link, not what it points to.
        [IO.Directory]::Delete($Link)
        Assert-Equal $Done.Code 1 'The exit code'
        Assert-That $Done.Text.Contains('is a link') 'It does not say why.'
        Assert-Equal (& $Place.Keeper).Id $Keeper 'The process number of the keeper'
    }
    Invoke-Check 'a keeper that gives up says why in the event log, and is restarted' {
        $Mark = Get-LogMark
        # Never ends within the 90 seconds that build.ps1 sets.
        Set-ServerMode 'slow wr-connect-host.exe 1000'
        Publish-StandIn '0.3.0' good
        [void](Wait-Log $Mark (Get-Text KeeperFailed) 150)
        $Entry = Wait-Until 'an entry in the Application event log' 20 { Get-ApplicationEvents | Select-Object -First 1 }
        $Text = $Entry.ReplacementStrings -join ' '
        Write-Note "      $($Entry.EntryType): $Text"
        Assert-Equal $Entry.EntryType 'Error' 'The kind of entry'
        Assert-That ($Text.Contains((Get-Text KeeperFailed)) -and $Text.Contains((Get-Text CheckNeverEnds))) 'The text is not the reason.'
        Set-ServerMode
        [void](Wait-Running '0.3.0' 90 $Mark)
    }
    Invoke-Check 'uninstall' { [void](Uninstall-Host) }
}
exit $Code
