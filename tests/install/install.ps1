# Install, permissions, the download helper, updates with the real host, uninstall, reinstall, and
# the rights of the host's roles.
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\guard.ps1"
. "$PSScriptRoot\machine.ps1"

# Names that an installer could leave behind.
function Get-Surroundings {
    Get-Service | Where-Object Name -notmatch '_[0-9a-f]{4,}$' | ForEach-Object { "service $($_.Name)" }
    foreach ($Folder in $env:ProgramFiles, ${env:ProgramFiles(x86)}, $env:ProgramData, "$env:USERPROFILE\Desktop", "$env:ProgramData\Microsoft\Windows\Start Menu\Programs", $env:SystemRoot, "$env:SystemRoot\System32\Tasks") {
        Get-ChildItem -Force $Folder -ErrorAction SilentlyContinue | ForEach-Object { "file $($_.FullName)" }
    }
    foreach ($Key in 'HKLM:\SOFTWARE', 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall') {
        Get-ChildItem $Key -ErrorAction SilentlyContinue | ForEach-Object { "key $($_.Name)" }
    }
    Get-NetFirewallRule -DisplayName '*WR*Connect*' -ErrorAction SilentlyContinue | ForEach-Object { "firewall rule $($_.DisplayName)" }
}

function Assert-Gone {
    Assert-That (-not (Get-KeeperService)) 'The service is still there.'
    foreach ($Folder in $ProgramFolder, $DataFolder) { Assert-That (-not (Test-Path $Folder)) "$Folder is still there." }
    $Left = @(Get-Process | Where-Object Name -like 'wr-connect-*')
    Assert-Equal $Left.Count 0 'The number of programs left'
}

# What the stand-in for the roles wrote, once it is from another main than $Old.
function Wait-RolesReport([string]$Old = '') {
    Wait-Until 'the report of the roles' 60 {
        $Text = Read-Shared "$DataFolder\roles.txt"
        if ($Text -and ($Text -split '\r?\n')[0] -ne $Old) { $Text }
    }
}

$Code = Invoke-Checks 'Install, update and uninstall' {
    $Before = @(Get-Surroundings)
    Invoke-Check 'the test server starts, and the PC trusts it' -Vital { Add-TestTrust; Start-UpdateServer }
    Publish-Program '0.1.0' "$Programs\fast\host-0.1.0.exe"

    Invoke-Check 'uninstall with nothing installed does no harm' { [void](Uninstall-Host); Assert-Gone }
    Invoke-Check 'silent install returns 0' -Vital { [void](Install-Host) }
    Invoke-Check 'service is running, automatic, LocalSystem, quoted, restarted after failures' { Assert-Service }
    Invoke-Check 'keeper starts the host' -Vital {
        $Found = Wait-Running '0.1.0' 60
        Assert-Equal $Found.Parent (& $Place.Keeper).Id 'The parent of the host'
        Assert-Equal $Found.CommandLine "`"$($Found.Path)`" run" 'The command line of the host'
    }
    Invoke-Check 'the status command tells the same' {
        $Done = Invoke-Program "$Programs\fast\host-0.1.0.exe" 'status'
        Assert-Equal $Done.Code 0 'The exit code'
        foreach ($Part in 'installed and running', 'Keeper: installed', '  0.1.0', '"current": "0.1.0"') {
            Assert-That $Done.Text.Contains($Part) "It does not say: $Part"
        }
    }
    Invoke-Check 'the installed host is this very program, and so is its hash file' {
        $Hash = (Get-FileHash "$Programs\fast\host-0.1.0.exe").Hash.ToLower()
        Assert-Equal (Get-FileHash "$ProgramFolder\versions\0.1.0\wr-connect-host.exe").Hash.ToLower() $Hash 'The hash of the program'
        Assert-Equal ([IO.File]::ReadAllText("$ProgramFolder\versions\0.1.0\host.sha256")) $Hash 'The hash file'
    }
    Invoke-Check 'permissions and owner of the program folder and all in it' { Assert-Permissions $ProgramFolder $true }
    Invoke-Check 'permissions and owner of the data folder, state and logs' {
        foreach ($File in 'state.json', 'logs\keeper.log') { Assert-That (Test-Path "$DataFolder\$File") "There is no $File." }
        Assert-Permissions $DataFolder $false
    }
    Invoke-Check 'a normal user can change nothing, and cannot read the data' {
        New-TestUser
        # Shows that the attempts themselves work: Windows lets whoever is signed in at the PC
        # add to a folder made here.
        $Open = "$env:PUBLIC\wr-connect-test"
        [void](New-Item -ItemType Directory -Force $Open)
        Assert-Equal (Invoke-AsUser 'add a file to' $Open) 'allowed' 'Adding a file to a public folder'
        Remove-Item -Recurse $Open
        Assert-Equal (Invoke-AsUser 'read' "$ProgramFolder\versions\0.1.0\wr-connect-host.exe") 'allowed' 'Reading the host'
        $Version = "$ProgramFolder\versions\0.1.0"
        $Tries = @(
            @('add a file to', $ProgramFolder), @('add a folder to', $ProgramFolder), @('rename', $ProgramFolder),
            @('write to', $KeeperExe), @('rename', $KeeperExe),
            @('add a folder to', "$ProgramFolder\versions"), @('add a file to', $Version), @('rename', $Version),
            @('write to', "$Version\wr-connect-host.exe"), @('write to', "$Version\host.sha256"),
            @('list', $DataFolder), @('add a file to', $DataFolder), @('rename', $DataFolder),
            @('read', "$DataFolder\state.json"), @('write to', "$DataFolder\state.json"),
            @('list', "$DataFolder\logs"), @('add a file to', "$DataFolder\logs"), @('read', "$DataFolder\logs\keeper.log")
        )
        $Problems = foreach ($Try in $Tries) {
            $Action, $Path = $Try
            $Result = Invoke-AsUser $Action $Path
            if ($Result -ne 'denied') { "$Action $Path`: $Result" }
        }
        Assert-That (-not $Problems) ($Problems -join '; ')
    }
    Invoke-Check '0.1.0 is proven' { [void](Wait-Log 0 (Get-Text Works '0.1.0') 60); Assert-State '0.1.0' '' '0.1.0' }

    Invoke-Check 'the download helper has almost no rights, and the keeper and host are SYSTEM' {
        $Report = "$Out\rights.txt"
        # Slow enough to be looked at: about 40 seconds for the program.
        Set-ServerMode "slow wr-connect-host.exe $([int]((Get-Item "$Programs\fast\host-0.1.1.exe").Length / 40))"
        Start-Inspection $Report
        Publish-Program '0.1.1' "$Programs\fast\host-0.1.1.exe"
        [void](Wait-Until 'the report about the running programs' 90 { Test-Path $Report })
        $Lines = @(Get-Content $Report)
        $Lines | ForEach-Object { Write-Note "      $_" }
        $Helper = $Lines | Where-Object { $_ -like 'helper: *' }
        Assert-That $Helper 'The helper was not seen.'
        foreach ($Role in 'keeper', 'host') {
            Assert-That ($Lines | Where-Object { $_.StartsWith("$Role`: account S-1-5-18, integrity S-1-16-16384,") }) "The $Role is not SYSTEM."
        }
        # LocalService, low integrity, and only the privilege that everyone has.
        Assert-That $Helper.StartsWith('helper: account S-1-5-19, integrity S-1-16-4096, privileges SeChangeNotifyPrivilege,') 'The helper has other rights.'
    }
    Invoke-Check 'update to 0.1.1, through redirects like those of GitHub' {
        [void](Wait-Log 0 (Get-Text Installed '0.1.1') 120)
        Set-ServerMode
        [void](Wait-Running '0.1.1' 60)
        $Asked = Get-ServerLines | Where-Object { $_ -like '*|asked|*' }
        foreach ($Part in 'github|/landonbakken/WR-Connect/releases/latest/download/release-manifest.json',
            'github|/landonbakken/WR-Connect/releases/download/v0.1.1/release-manifest.json.sig',
            'github|/landonbakken/WR-Connect/releases/download/v0.1.1/wr-connect-host.exe',
            'files|/v0.1.1/wr-connect-host.exe?signature=') {
            Assert-That ($Asked | Where-Object { $_.Contains($Part) }) "Nobody asked for $Part"
        }
        Assert-Equal (Get-FileHash "$ProgramFolder\versions\0.1.1\wr-connect-host.exe").Hash (Get-FileHash "$Programs\fast\host-0.1.1.exe").Hash 'The hash of the program'
        Assert-Equal ([IO.File]::ReadAllText("$ProgramFolder\versions\0.1.1\host.sha256")) (Get-FileHash "$Programs\fast\host-0.1.1.exe").Hash.ToLower() 'The hash file'
        Assert-Equal (Get-FailureCount 0) 0 'The number of failures'
        Assert-NoLeftovers
    }
    Invoke-Check 'state.json is right after the update, and once it is proven' {
        Assert-Equal (Get-State).previous '0.1.0' 'previous'
        [void](Wait-Log 0 (Get-Text Works '0.1.1') 60)
        [void](Wait-Until 'the state to be saved' 5 { (Get-State).proven -eq '0.1.1' })
        Assert-State '0.1.1' '0.1.0' '0.1.1'
        Assert-Equal (Get-State).attempts 0 'attempts'
    }
    Invoke-Check 'an old version is deleted only after the newest is proven' {
        $Mark = Get-LogMark
        Publish-StandIn '0.1.2' good
        [void](Wait-Running '0.1.2' 60 $Mark)
        Assert-That (Test-Path "$ProgramFolder\versions\0.1.0") '0.1.0 was deleted too early.'
        [void](Wait-Log $Mark (Get-Text Works '0.1.2') 60)
        [void](Wait-Until 'version 0.1.0 to be deleted' 10 { -not (Test-Path "$ProgramFolder\versions\0.1.0") })
        Assert-Equal "$(Get-ChildItem "$ProgramFolder\versions" | Sort-Object Name)" '0.1.1 0.1.2' 'The versions left'
    }
    Invoke-Check 'files made by the keeper have the right permissions too' {
        Assert-Permissions $ProgramFolder $true
        Assert-Permissions $DataFolder $false
    }
    Invoke-Check 'stopping and starting the service is no failure' {
        Stop-Keeper
        Assert-Equal (Get-State).attempts 0 'attempts'
        $Mark = Get-LogMark
        Start-Keeper
        [void](Wait-Running '0.1.2' 30 $Mark)
        Assert-Equal (Get-FailureCount 0) 0 'The number of failures'
    }

    Invoke-Check 'uninstall from the installed copy is refused, and changes nothing' {
        # A clean copy of the real program there, because 0.1.2 is a stand-in.
        $Done = Invoke-Program "$ProgramFolder\versions\0.1.1\wr-connect-host.exe" 'uninstall --silent'
        Assert-Equal $Done.Code 1 'The exit code'
        Assert-That $Done.Text.Contains('run Uninstall from that copy') 'It does not say what to do.'
        Assert-Service
    }
    Invoke-Check 'uninstall removes the service, both folders and every program' { [void](Uninstall-Host); Assert-Gone }
    Invoke-Check 'nothing else on the PC was changed' {
        $After = @(Get-Surroundings)
        $Other = @(Compare-Object $Before $After | ForEach-Object { "$($_.SideIndicator) $($_.InputObject)" })
        # Windows itself may add something meanwhile, so only our own names count.
        $Other | ForEach-Object { Write-Note "      Changed meanwhile: $_" }
        $Ours = @($Other | Where-Object { $_ -match 'wr.?connect' })
        Assert-Equal $Ours.Count 0 'The number of things left behind'
    }
    Invoke-Check 'reinstall works, with a newer version' {
        Publish-Program '0.1.1' "$Programs\fast\host-0.1.1.exe"
        [void](Install-Host '0.1.1')
        [void](Wait-Running '0.1.1' 60)
        Assert-Service
        Assert-Equal "$(Get-ChildItem "$ProgramFolder\versions")" '0.1.1' 'The versions'
        Assert-Permissions $DataFolder $false
    }

    # Played by a stand-in, but started by the host's own code, below the real keeper.
    Invoke-Check 'the host can start its network and agent roles' -Vital {
        Publish-StandIn '0.1.2' roles
        $script:Roles = @((Wait-RolesReport) -split '\r?\n')
        $Roles | ForEach-Object { Write-Note "      $_" }
        Assert-That (-not ($Roles -like 'failed: *')) 'A role could not be started.'
        [void](Wait-Log 0 (Get-Text Works '0.1.2') 60)
    }
    Invoke-Check 'network can use UDP, and the agent is in no job' {
        Assert-That ($Roles -contains 'network says: UDP works') 'Network cannot use UDP.'
        Assert-That ($Roles -match '^agent \d+ session \d+ in a job: False$') 'The agent is in a job.'
    }
    Invoke-Check 'the real host program starts with the rights of network' {
        $Line = "$($Roles -like 'real host as network: *')"
        Assert-That $Line 'It was not tried.'
        # Windows ends a program with an error like 0xc0000142 if one of its DLLs cannot load.
        Assert-That ($Line -notlike '*: 0xc*') "It could not start: $Line"
    }
    Invoke-Check 'network is LocalService with almost no rights, the agent is SYSTEM on the monitor' {
        $Report = "$Out\rights-roles.txt"
        Start-Inspection $Report '-Now'
        [void](Wait-Until 'the report about the running programs' 60 { Test-Path $Report })
        $Lines = @(Get-Content $Report)
        $Lines | ForEach-Object { Write-Note "      $_" }
        $Network = @($Lines | Where-Object { $_ -like '*wr-connect-host.exe" network*' })
        $Agent = @($Lines | Where-Object { $_ -like '*wr-connect-host.exe" agent *' })
        Assert-Equal $Network.Count 1 'The number of network roles'
        Assert-Equal $Agent.Count 1 'The number of agents'
        Assert-That $Network[0].StartsWith('host: account S-1-5-19, integrity S-1-16-4096, privileges SeChangeNotifyPrivilege, session 0,') 'Network has other rights.'
        Assert-That $Agent[0].StartsWith('host: account S-1-5-18, integrity S-1-16-16384,') 'The agent is not SYSTEM.'
        $Session = [regex]::Match("$($Roles -like 'agent *')", 'session (\d+)').Groups[1].Value
        Assert-That ($Session -ne '0') 'The monitor shows session 0.'
        Assert-That $Agent[0].Contains(", session $Session,") "The agent is not in session $Session."
    }
    Invoke-Check 'both roles end when main is killed, and the keeper starts all three again' {
        $Before = @(Get-Hosts)
        Assert-Equal $Before.Count 3 'The number of programs of the host'
        (Get-Process -Id ([int]($Roles[0] -replace '^main '))).Kill()
        [void](Wait-Until 'the old programs to end' 10 {
            $Left = @(Get-Hosts | ForEach-Object Id)
            -not ($Before | Where-Object { $Left -contains $_.Id })
        })
        $Again = @((Wait-RolesReport $Roles[0]) -split '\r?\n')
        Assert-That (-not ($Again -like 'failed: *')) 'A role could not be started again.'
        Assert-Equal @(Get-Hosts).Count 3 'The number of programs of the host'
    }
    Invoke-Check 'uninstall a second time' { [void](Uninstall-Host); Assert-Gone }
}
exit $Code
