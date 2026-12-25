# The checks of updates, rollbacks and a keeper that is killed. They touch only the folders and
# processes in $Place, so selftest.ps1 can try them without installing anything. Needs common.ps1.
# Times are those that build.ps1 sets in the fast programs.

# Every way in which a release or a download can be wrong. Starts with 0.1.0 running and nothing
# published yet.
function Test-Refusals {
    $Bad = @(
        # Name, version, fault of the release, server mode, any of these reasons
        ,@('nothing was published yet', '', '', '', @((Get-Text ServerError '404')))
        ,@('manifest sent on to http', '0.2.0', '', 'plain release-manifest.json', @((Get-Text BadRedirect), (Get-Text ServerError '302')))
        ,@('download cut off', '0.2.1', '', 'cut wr-connect-host.exe', @((Get-Text Unreachable), (Get-Text HelperFailed), (Get-Text PackageCut)))
        ,@('server sends too little', '0.2.2', '', 'short wr-connect-host.exe', @((Get-Text PackageCut)))
        ,@('server sends far too much', '0.2.3', '', 'huge release-manifest.json', @((Get-Text TooLarge)))
        ,@('server stops in the middle', '0.2.4', '', 'stall wr-connect-host.exe', @((Get-Text Unreachable '12002')))
        ,@('program sent on to http', '0.2.5', '', 'plain wr-connect-host.exe', @((Get-Text BadRedirect), (Get-Text ServerError '302')))
        ,@('signed with another key', '0.2.6', '-stranger', '', @((Get-Text WrongKey)))
        ,@('manifest changed after signing', '0.2.7', 'manifest', '', @((Get-Text WrongSignature)))
        ,@('program larger than in the manifest', '0.2.8', 'too-big', '', @((Get-Text PackageLarger)))
        ,@('program smaller than in the manifest', '0.2.9', 'too-small', '', @((Get-Text PackageCut)))
        ,@('program with another hash', '0.2.10', 'hash', '', @((Get-Text WrongHash)))
        ,@('older version', '0.0.9', '', '', @((Get-Text NotNewer '0.0.9')))
    )
    foreach ($Case in $Bad) {
        $Name, $Version, $Fault, $Mode, $Reasons = $Case
        Invoke-Check "refused: $Name" {
            $Before = (Wait-Running '0.1.0' 30).Id
            # A text that is the same as the last one is not logged again, so the neighbours in the
            # list above differ. The first one may be in the log already.
            $Mark = if ($Version) { Get-LogMark } else { 0 }
            # No latest release while the fault changes. A check in between would otherwise get the
            # last release without its fault, or the next one without its own.
            if ($Version -and (Test-Path "$Site\latest.txt")) { Remove-Item "$Site\latest.txt" }
            Set-ServerMode $Mode
            if ($Fault -eq '-stranger') {
                Publish-StandIn $Version good -Key stranger
            } elseif ($Version) {
                Publish-StandIn $Version good $Fault
            }
            Write-Note "      $(Wait-Log $Mark $Reasons 75)"
            if ($Version) {
                Assert-That (-not (Test-Path "$($Place.Program)\versions\$Version")) 'It got a version folder.'
            }
            Wait-Until 'the download to be deleted' 3 { -not (Test-Path "$($Place.Program)\wr-connect-host.exe.new") } | Out-Null
            Assert-Equal (Get-State).current '0.1.0' 'current'
            Assert-Equal (Wait-Running '0.1.0' 5).Id $Before 'The process number of the host'
        }
    }
    Invoke-Check 'nothing was asked for without HTTPS' {
        Assert-That (-not (Get-ServerLines | Where-Object { $_ -like '*|asked|plain|*' })) 'The http server was asked.'
    }
    Invoke-Check 'a program with a wrong hash is soon downloaded less often' {
        Publish-StandIn '0.3.0' good hash
        $Times = Wait-Until 'four downloads' 90 { $Found = @(Get-Downloads '0.3.0'); if ($Found.Count -ge 4) { , $Found } }
        $Gaps = 1..3 | ForEach-Object { [int]($Times[$_] - $Times[$_ - 1]).TotalSeconds }
        Write-Note "      Seconds between the downloads: $($Gaps -join ', ')"
        Assert-That ($Gaps[0] -lt 13 -and $Gaps[1] -lt 13 -and $Gaps[2] -ge 14) "The gaps are $($Gaps -join ', ')."
    }
    Invoke-Check 'server down, then back with a good release signed with the backup key' {
        $Mark = Get-LogMark
        Stop-UpdateServer
        Write-Note "      $(Wait-Log $Mark @((Get-Text Unreachable)) 75)"
        [void](Wait-Running '0.1.0' 5)
        Publish-StandIn '0.3.1' good -Key "$Programs\backup.testkey"
        Start-UpdateServer
        [void](Wait-Running '0.3.1' 60 $Mark)
        Assert-State '0.3.1' '0.1.0' '0.1.0'
        Assert-NoLeftovers
    }
}

# One bad release: installed, fails three times, and 0.1.0 comes back for good.
function Test-BadRelease([string]$Version, [string]$Behaviour, [string]$Reason, [double]$Seconds) {
    Invoke-Check "rolled back: $Behaviour" {
        $Mark = Get-LogMark
        # The self-test has already used some of these versions for refused releases.
        $Earlier = @(Get-Downloads $Version).Count
        Publish-StandIn $Version $Behaviour
        [void](Wait-Log $Mark (Get-Text Installed $Version) 60)
        [void](Wait-Log $Mark (Get-Text Switching '0.1.0') $Seconds)
        [void](Wait-Running '0.1.0' 30 $Mark)
        Assert-Equal (Get-FailureCount $Mark $Version) 3 'The number of failures'
        Assert-State '0.1.0' $Version '0.1.0' $Version
        $Saved = (Get-State).rolled_back.reason
        Assert-That $Saved.Contains($Reason) "The saved reason is: $Saved"
        Assert-That (@(Get-Hosts $Version).Count -eq 0) 'Something of the bad version still runs.'
        # Two more regular checks see the same release.
        [void](Wait-Log $Mark (Get-Text GivenUp $Version) 40)
        Start-Sleep 17
        Assert-Equal (@(Get-Downloads $Version).Count - $Earlier) 1 'The number of downloads'
        [void](Wait-Running '0.1.0' 5)
    }
}

# Starts with 0.1.0 running, which must become healthy first.
function Test-Rollbacks {
    Invoke-Check 'version 0.1.0 is proven after its healthy time' -Vital {
        [void](Wait-Log 0 (Get-Text Works '0.1.0') 60)
        [void](Wait-Until 'the saved state' 5 { (Get-State).proven -eq '0.1.0' })
        Assert-State '0.1.0' '' '0.1.0'
    }
    # Each one is newer than the last, so this also shows that a newer release is tried.
    Test-BadRelease '0.2.0' crash-at-start (Get-Text EndedByItself) 40
    Test-BadRelease '0.2.1' never-ready (Get-Text NotReady) 90
    Test-BadRelease '0.2.2' hang (Get-Text Silent) 70
    Test-BadRelease '0.2.3' crash-soon (Get-Text EndedByItself) 60
    Test-BadRelease '0.2.4' leaves-child (Get-Text EndedByItself) 40
    Invoke-Check 'two bad releases in a row go back to the last good one' {
        $Mark = Get-LogMark
        Publish-StandIn '0.2.5' crash-soon
        [void](Wait-Log $Mark (Get-Text Installed '0.2.5') 60)
        # Arrives while the first one is still failing, or just after.
        Publish-StandIn '0.2.6' crash-at-start
        [void](Wait-Log $Mark (Get-Text Installed '0.2.6') 60)
        $Second = Get-LogMark
        [void](Wait-Running '0.1.0' 60 $Second)
        Assert-State '0.1.0' '0.2.6' '0.1.0' '0.2.6'
    }
    Invoke-Check 'a version that was healthy is restarted after a crash, not rolled back' {
        $Mark = Get-LogMark
        Publish-StandIn '0.3.0' crash-late
        [void](Wait-Log $Mark (Get-Text Works '0.3.0') 90)
        [void](Wait-Log $Mark (Get-Text Failed '0.3.0') 30)
        $Second = Get-LogMark
        [void](Wait-Running '0.3.0' 30 $Second)
        Assert-State '0.3.0' '0.1.0' '0.3.0'
        Assert-Equal (Get-LogCount $Mark (Get-Text Switching '0.1.0')) 0 'The number of rollbacks'
    }
    Invoke-Check 'the fixed release is installed, and only then are old versions deleted' {
        $Mark = Get-LogMark
        Publish-StandIn '0.3.1' good
        [void](Wait-Log $Mark (Get-Text Ready '0.3.1') 60)
        Assert-That (Test-Path "$($Place.Program)\versions\0.1.0") '0.1.0 was deleted before 0.3.1 was proven.'
        [void](Wait-Log $Mark (Get-Text Works '0.3.1') 60)
        [void](Wait-Until 'the older versions to be deleted' 10 {
            "$(Get-ChildItem "$($Place.Program)\versions" | Sort-Object Name)" -eq '0.3.0 0.3.1'
        })
        Assert-State '0.3.1' '0.3.0' '0.3.1'
        Assert-That ($null -eq (Get-State).last_failure) 'The last failure is still there.'
    }
}

# Kills the keeper as soon as $When is true, then waits until the newest version runs after all.
# $Landed says right after the kill whether it really hit that moment. If not, the whole case is
# tried again with a newer release: 0.4.<Number><try>, or no release if $Number is 0. $Hold opens
# a file that the keeper then has to wait for, so that a short moment lasts long enough.
function Test-Kill([string]$Moment, [int]$Number, [scriptblock]$When, [scriptblock]$Landed, [string]$Mode = '', [scriptblock]$Hold = $null) {
    Invoke-Check "keeper killed: $Moment" {
        $Hit = $false
        for ($Try = 1; -not $Hit; $Try++) {
            Assert-That ($Try -le 4) "The kill never landed: $Moment"
            $Version = if ($Number) { "0.4.$Number$Try" } else { '' }
            $Mark = Get-LogMark
            $Keeper = Get-Process -Id (& $Place.Keeper).Id
            # Opens it now, because there is no time for that later.
            [void]$Keeper.Handle
            Set-ServerMode $Mode
            # Large, so that every step takes a moment.
            if ($Version) { Publish-StandIn $Version good -Size 40000000 }
            $Held = $null
            try {
                $Clock = [Diagnostics.Stopwatch]::StartNew()
                while (-not (& $When)) {
                    if ($Hold -and -not $Held) { $Held = & $Hold }
                    if ($Clock.Elapsed.TotalSeconds -gt 90) { throw "The moment never came: $Moment" }
                }
                # Only for a download that is waiting anyway: looking takes too long for the other moments.
                if ($Mode) { Assert-That @(& $Place.Helpers).Count 'No download helper was running.' }
                $Keeper.Kill()
                $Killed = Get-Date
                $Clock.Restart()
                # Nothing more is written once it is gone, and the next keeper is not there yet.
                $Keeper.WaitForExit()
                $Hit = [bool](& $Landed)
                if ($Version) {
                    $Files = @(Get-ChildItem "$($Place.Program)\versions\$Version" -ErrorAction SilentlyContinue | ForEach-Object { "$($_.Name) ($($_.Length))" })
                    Write-Note "      At that moment: current $((Get-State).current), files of $Version`: $($Files -join ', ')"
                }
            } finally {
                if ($Held) { $Held.Dispose() }
            }
            if (-not $Hit) { Write-Note '      The kill missed that moment.' }
            [void](Wait-Until 'the old host and helper to end' 5 { -not (Get-Processes | Where-Object { $_.CreationDate -lt $Killed }) })
            $Text = Read-Shared "$($Place.Data)\state.json"
            if ($null -ne $Text) { [void]($Text | ConvertFrom-Json) }
            Set-ServerMode
            $New = Wait-Until 'Windows to restart the keeper' 60 { & $Place.Keeper | Where-Object { $_.Id -ne $Keeper.Id } }
            Write-Note "      Restarted after $([int]$Clock.Elapsed.TotalSeconds) seconds."
            Assert-Equal @($New).Count 1 'The number of keepers'
            $Expected = if ($Version) { $Version } else { (Get-State).current }
            # If it was already ready, it has to be ready again in the new keeper.
            $Mark = Wait-Until 'the new keeper in the log' 20 {
                $Lines = @(Get-LogLines)
                for ($i = $Lines.Count - 1; $i -ge $Mark; $i--) { if ($Lines[$i] -match ' keeper [\d.]+.* started\.$') { return $i } }
            }
            [void](Wait-Running $Expected 90 $Mark)
            Assert-NoLeftovers
        }
        if ($Version) { $script:Newest = $Version }
    }
}

# Starts with any version running. Uses versions 0.4.x, and leaves the last one in $script:Newest.
function Test-Kills {
    $Folder = "$($Place.Program)\versions"
    $Download = "$($Place.Program)\wr-connect-host.exe.new"
    # Nothing if the file is not there yet, or cannot be opened just now.
    $Open = { param($Path) if ([IO.File]::Exists($Path)) { try { [IO.File]::Open($Path, 'Open', 'Read', 'ReadWrite') } catch {} } }

    Test-Kill 'while nothing happens' 0 { $true } { -not [IO.File]::Exists($Download) }
    Test-Kill 'while the manifest is downloaded' 1 {
        @(Get-Downloads $Version 'release-manifest.json').Count -and @(& $Place.Helpers).Count
    } {
        -not @(Get-Downloads $Version).Count -and -not (Test-Path "$Folder\$Version")
    } 'stall release-manifest.json'
    Test-Kill 'while the program is downloaded' 2 {
        if (@(Get-Downloads $Version).Count) { Start-Sleep 1; $true }
    } {
        # The file has its full size from the start, so the server says whether it sent it all.
        [IO.File]::Exists($Download) -and -not (Test-Path "$Folder\$Version") -and
            -not (Get-ServerLines | Where-Object { $_ -like "*|sent|files|/v$Version/wr-connect-host.exe[?]*" })
    } 'slow wr-connect-host.exe 2000000'
    # While the download is held open, it cannot be moved.
    Test-Kill 'after the version folder was made' 3 { [IO.Directory]::Exists("$Folder\$Version") } {
        (Test-Path "$Folder\$Version") -and -not (Test-Path "$Folder\$Version\wr-connect-host.exe")
    } -Hold { & $Open $Download }
    Test-Kill 'after the program was moved' 4 { [IO.File]::Exists("$Folder\$Version\wr-connect-host.exe") } {
        (Test-Path "$Folder\$Version\wr-connect-host.exe") -and -not (Test-Path "$Folder\$Version\host.sha256")
    }
    # While state.json is held open, it cannot be replaced.
    Test-Kill 'after the hash was written' 5 {
        $Hash = Read-Shared "$Folder\$Version\host.sha256"
        $Hash -and $Hash.Length -eq 64
    } {
        "$(Read-Shared "$Folder\$Version\host.sha256")".Length -eq 64 -and (Get-State).current -ne $Version
    } -Hold { if ([IO.File]::Exists("$Folder\$Version\wr-connect-host.exe")) { & $Open "$($Place.Data)\state.json" } }
    Test-Kill 'after the state was saved' 6 {
        $Text = Read-Shared "$($Place.Data)\state.json"
        $Text -and $Text.Contains("`"current`": `"$Version`"")
    } {
        (Get-State).current -eq $Version -and (Get-LogCount $Mark (Get-Text Started $Version)) -eq 0
    }
    Test-Kill 'after the new version was started' 7 { @(Get-LogLines | Select-Object -Last 3) -like "*$(Get-Text Started $Version)" } {
        (Get-State).current -eq $Version -and (Get-State).proven -ne $Version -and (Get-LogCount $Mark (Get-Text Started $Version))
    }
}

# Starts with $script:Newest running, still published, and any older version beside it.
function Test-StateProblems {
    $StateFile = "$($Place.Data)\state.json"
    $Folder = "$($Place.Program)\versions"
    Invoke-Check "version $Newest is proven" {
        [void](Wait-Log 0 (Get-Text Works $Newest) 60)
        [void](Wait-Until 'two versions' 10 { @(Get-ChildItem $Folder).Count -eq 2 })
    }
    foreach ($Damage in @('nonsense', 'no {json'), @('cut off', '{ "format": 1, "current": "0.4'), @('empty', '')) {
        $Name, $Text = $Damage
        Invoke-Check "state.json damaged: $Name" {
            & $Place.Stop
            [IO.File]::WriteAllText($StateFile, $Text)
            $Mark = Get-LogMark
            & $Place.Start
            [void](Wait-Log $Mark (Get-Text StateDamaged) 20)
            [void](Wait-Running $Newest 30 $Mark)
        }
    }
    Invoke-Check 'state.json deleted' {
        & $Place.Stop
        Remove-Item $StateFile
        $Mark = Get-LogMark
        & $Place.Start
        [void](Wait-Running $Newest 30 $Mark)
    }
    Invoke-Check 'state.json locked for a moment is waited for' {
        & $Place.Stop
        $Mark = Get-LogMark
        $Held = [IO.File]::Open($StateFile, 'Open', 'Read', 'None')
        try {
            & $Place.Start
            [void](Wait-Log $Mark (Get-Text StateLocked) 20)
            Assert-Equal (Get-LogCount $Mark (Get-Text Started)) 0 'The number of started hosts'
        } finally { $Held.Dispose() }
        [void](Wait-Running $Newest 30 $Mark)
    }
    Invoke-Check 'state.json locked for long does not stop the host, and is saved later' {
        & $Place.Stop
        $Mark = Get-LogMark
        $Held = [IO.File]::Open($StateFile, 'Open', 'Read', 'None')
        try {
            & $Place.Start
            [void](Wait-Log $Mark (Get-Text Ready $Newest) 60)
            [void](Wait-Log $Mark (Get-Text StateNotSaved) 10)
        } finally { $Held.Dispose() }
        [void](Wait-Running $Newest 30 $Mark)
        [void](Wait-Until 'the state to be saved' 30 { (Get-State).attempts -eq 1 -or (Get-State).proven -eq $Newest })
    }
    Invoke-Check 'the running version was quarantined: the older one runs, then it is downloaded again' {
        & $Place.Stop
        $Older = @(Get-ChildItem $Folder | Where-Object Name -ne $Newest)[0].Name
        Remove-Item "$Folder\$Newest\wr-connect-host.exe"
        $Mark = Get-LogMark
        & $Place.Start
        [void](Wait-Log $Mark (Get-Text Unusable $Newest) 20)
        [void](Wait-Log $Mark (Get-Text Started $Older) 20)
        [void](Wait-Log $Mark (Get-Text Installed $Newest) 60)
        [void](Wait-Running $Newest 30 $Mark)
    }
    Invoke-Check 'every version was quarantined: the latest is downloaded again' {
        & $Place.Stop
        Remove-Item "$Folder\*\wr-connect-host.exe"
        $Mark = Get-LogMark
        & $Place.Start
        [void](Wait-Log $Mark (Get-Text NothingToRun) 20)
        [void](Wait-Running $Newest 60 $Mark)
    }
}
