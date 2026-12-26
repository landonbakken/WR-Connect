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

# The host's own log. Unlike the keeper's, no other check waits for its texts.
function Wait-HostLog([string]$Wanted, [double]$Seconds = 30) {
    [void](Wait-Until "'$Wanted' in the host's log" $Seconds {
        $Text = Read-Shared "$DataFolder\logs\host.log"
        $Text -and $Text.Contains($Wanted)
    })
}

# The process that plays this role now, unless it is $Old, which must be gone.
function Wait-Role([string]$Role, [int]$Old = 0, [double]$Seconds = 20) {
    Wait-Until "the $Role role" $Seconds {
        $Found = @(Get-Hosts | Where-Object { $_.CommandLine -match "`" $Role\b" })
        if ($Found.Count -eq 1 -and $Found[0].Id -ne $Old) { $Found[0] }
    }
}

# Whether somebody is signed in at the monitor of this PC. Only then is there a user helper.
function Test-SignedIn { [bool](Get-CimInstance Win32_ComputerSystem).UserName }

# Connects as a client on this PC. The key stays in its file.
function Invoke-Client([string]$Words = '') {
    Invoke-Program "$Programs\connect.exe" "127.0.0.1:47850 `"$DataFolder\host.key`" $Words"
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
            @('list', "$DataFolder\logs"), @('add a file to', "$DataFolder\logs"), @('read', "$DataFolder\logs\keeper.log"), @('read', "$DataFolder\logs\host.log")
        )
        $Problems = foreach ($Try in $Tries) {
            $Action, $Path = $Try
            $Result = Invoke-AsUser $Action $Path
            if ($Result -ne 'denied') { "$Action $Path`: $Result" }
        }
        Assert-That (-not $Problems) ($Problems -join '; ')
    }
    Invoke-Check 'the host makes its key at start, show-key shows it, and only administrators can read it' {
        $Exe = "$Programs\fast\host-0.1.0.exe"
        $KeyFile = "$DataFolder\host.key"
        [void](Wait-Until 'the key' 30 { Test-Path $KeyFile })
        Wait-HostLog 'a new one was made'
        $First = Invoke-Program $Exe 'show-key'
        Assert-Equal $First.Code 0 'The exit code'
        $Key = [IO.File]::ReadAllText($KeyFile)
        # The key itself is never written to the output of this test.
        Assert-That ($Key -match '^[0-9a-f]{8}( [0-9a-f]{8}){8}$') 'The file does not hold a key.'
        Assert-That ($First.Text.Contains($Key) -and -not $First.Text.Contains('a new one was made')) 'It does not show the key of the host.'
        Assert-That (-not (Read-Shared "$DataFolder\logs\host.log").Contains($Key)) 'The key is in the log.'
        $Second = Invoke-Program $Exe 'show-key'
        Assert-That ($Second.Text.Contains($Key) -and -not $Second.Text.Contains('a new one was made')) 'It does not show the same key again.'
        Assert-That (-not (Test-Path "$KeyFile.new")) 'The temporary file is still there.'
        Assert-That (Get-Acl $KeyFile).AreAccessRulesProtected 'The key takes permissions from its folder.'
        $Place.OldKey = $Key
        Assert-Permissions $DataFolder $false
        Assert-Permissions $ProgramFolder $true
        foreach ($Action in 'read', 'write to') { Assert-Equal (Invoke-AsUser $Action $KeyFile) 'denied' "A normal user trying to $Action the key" }
    }
    Invoke-Check 'the host adds its firewall rule at start; it is repaired, and never doubled' {
        Wait-HostLog 'The firewall rule was added or corrected.'
        # The host looks again only after minutes, so a test program calls the same code.
        $HostExe = "$ProgramFolder\versions\0.1.0\wr-connect-host.exe"
        $Name = 'WR-Connect (UDP-In)'
        $Policy = New-Object -ComObject HNetCfg.FwPolicy2
        $Others = @($Policy.Rules | Where-Object Name -ne $Name).Count
        $Ours = { @($Policy.Rules | Where-Object Name -eq $Name) }
        $Ensure = {
            param([string]$Expected, [string]$Words = '')
            $Done = Invoke-Program "$Programs\firewall-rule.exe" "`"$HostExe`" 47850 $Words"
            Assert-Equal $Done.Code 0 "The exit code ($($Done.Text))"
            Assert-Equal ($Done.Text -split '\r?\n')[0] $Expected 'What it did'
            Assert-Equal @(& $Ours).Count 1 'The number of rules'
        }
        & $Ensure 'unchanged'
        $Rule = @(& $Ours)[0]
        Assert-Equal $Rule.ApplicationName $HostExe 'The program'
        Assert-Equal "$($Rule.Protocol) $($Rule.LocalPorts) $($Rule.Direction) $($Rule.Action) $($Rule.Enabled) $($Rule.Profiles)" '17 47850 1 1 True 2147483647' 'The rule'
        Assert-Equal $Rule.RemoteAddresses '100.64.0.0/255.192.0.0' 'The remote addresses'
        $Rule.RemoteAddresses = '*'
        & $Ensure 'changed'
        & $Ensure 'unchanged'
        $Twin = New-Object -ComObject HNetCfg.FwRule
        $Twin.Name = $Name
        $Policy.Rules.Add($Twin)
        Assert-Equal @(& $Ours).Count 2 'The number of rules with a second one'
        & $Ensure 'changed'
        & $Ensure 'changed' 'lan'
        & $Ensure 'unchanged' 'lan'
        # Left there for the uninstaller.
        & $Ensure 'changed'
        Assert-Equal @($Policy.Rules | Where-Object Name -ne $Name).Count $Others 'The number of other rules'
    }
    Invoke-Check '0.1.0 is proven' {
        [void](Wait-Log 0 (Get-Text Works '0.1.0') 60)
        [void](Wait-Until 'the state to be saved' 5 { (Get-State).proven -eq '0.1.0' })
        Assert-State '0.1.0' '' '0.1.0'
    }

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
    Invoke-Check 'the firewall rule is for the new version now' {
        [void](Wait-Until 'the rule for 0.1.1' 30 {
            $Rules = @((New-Object -ComObject HNetCfg.FwPolicy2).Rules | Where-Object Name -eq 'WR-Connect (UDP-In)')
            $Rules.Count -eq 1 -and $Rules[0].ApplicationName -eq "$ProgramFolder\versions\0.1.1\wr-connect-host.exe"
        })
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
    Invoke-Check 'uninstall removes the service, both folders, every program and the firewall rule' {
        [void](Uninstall-Host)
        Assert-Gone
        Assert-Equal @((New-Object -ComObject HNetCfg.FwPolicy2).Rules | Where-Object Name -like '*WR-Connect*').Count 0 'The number of firewall rules'
    }
    Invoke-Check 'nothing else on the PC was changed' {
        $After = @(Get-Surroundings)
        $Other = @(Compare-Object $Before $After | ForEach-Object { "$($_.SideIndicator) $($_.InputObject)" })
        # Windows itself may add something meanwhile, so only our own names count.
        $Other | ForEach-Object { Write-Note "      Changed meanwhile: $_" }
        $Ours = @($Other | Where-Object { $_ -match 'wr.?connect' })
        Assert-Equal $Ours.Count 0 'The number of things left behind'
    }
    Invoke-Check 'a data folder that a user made before the install is moved aside, with the key in it' {
        # A key that is right in every way, except that somebody else knows it.
        [void](New-Item -ItemType Directory $DataFolder)
        [IO.File]::WriteAllText("$DataFolder\host.key", $Place.OldKey)
        # Taken over in place, this would be refused, or change a file somewhere else.
        # On the same drive as the data folder, because a file cannot have names on two drives.
        $SecondName = "$env:ProgramData\wr-connect-test-second-name.txt"
        [IO.File]::WriteAllText($SecondName, '{"lan": true}')
        [void](New-Item -ItemType HardLink -Path "$DataFolder\host.json" -Value $SecondName)
        Set-UserOwner $DataFolder
        $Done = Install-Host '0.1.1'
        Assert-That $Done.Text.Contains('did not belong to an administrator') 'It does not say so.'
        $Aside = @(Get-ChildItem "$env:ProgramData\WR-Connect.refused-*")
        Assert-Equal $Aside.Count 1 'The number of folders moved aside'
        Assert-That (Test-Path "$($Aside[0].FullName)\host.key") 'The planted key is not in it.'
        Assert-That (-not (Test-Path "$DataFolder\host.json")) 'The planted host.json is in use.'
        [void](Wait-Until 'a key of its own' 30 { Test-Path "$DataFolder\host.key" })
        Assert-That ([IO.File]::ReadAllText("$DataFolder\host.key") -ne $Place.OldKey) 'The planted key is in use.'
        Assert-Permissions $DataFolder $false
        Assert-Equal ([IO.File]::ReadAllText($SecondName)) '{"lan": true}' 'The file somewhere else'
        Remove-Item -Recurse -Force $Aside[0].FullName
        Remove-Item $SecondName
    }
    Invoke-Check 'a planted key that an older installer kept is refused, and a repair keeps the real one' {
        $Exe = "$Programs\fast\host-0.1.1.exe"
        $KeyFile = "$DataFolder\host.key"
        [IO.File]::WriteAllText($KeyFile, $Place.OldKey)
        $Done = Invoke-Program $Exe 'show-key'
        Assert-Equal $Done.Code 1 'The exit code'
        Assert-That $Done.Text.Contains('did not make it') 'It does not say why.'
        Assert-That (-not $Done.Text.Contains($Place.OldKey)) 'It shows the planted key.'
        Remove-Item $KeyFile
        $Done = Invoke-Program $Exe 'show-key'
        Assert-Equal $Done.Code 0 'The exit code with no key'
        $Key = [IO.File]::ReadAllText($KeyFile)
        Assert-That ($Key -ne $Place.OldKey) 'The new key is the planted one.'
        [void](Install-Host '0.1.1')
        $Done = Invoke-Program $Exe 'show-key'
        Assert-That ($Done.Code -eq 0 -and $Done.Text.Contains($Key)) 'The key is another one after a repair.'
        Assert-Permissions $DataFolder $false
        [void](Uninstall-Host)
        Assert-Gone
    }
    Invoke-Check 'reinstall works, with a newer version' {
        Publish-Program '0.1.1' "$Programs\fast\host-0.1.1.exe"
        [void](Install-Host '0.1.1')
        [void](Wait-Running '0.1.1' 60)
        Assert-Service
        Assert-Equal "$(Get-ChildItem "$ProgramFolder\versions")" '0.1.1' 'The versions'
        Assert-Permissions $DataFolder $false
    }

    # The real roles, below the real keeper.
    Invoke-Check 'without Tailscale the host is healthy, with an agent but no network role' {
        $Main = Wait-Running '0.1.1' 5
        Wait-HostLog 'Tailscale'
        Assert-Equal (Wait-Role agent).Parent $Main.Id 'The parent of the agent'
        Assert-Equal @(Get-Hosts | Where-Object { $_.CommandLine -match '" network' }).Count 0 'The number of network roles'
        [void](Wait-Log 0 (Get-Text Works '0.1.1') 60)
        Assert-Equal (Wait-Running '0.1.1' 5).Id $Main.Id 'The process number of main'
        Assert-Equal (Get-FailureCount 0) 0 'The number of failures'
    }
    Invoke-Check 'with "lan" on, the real roles run with the right accounts' -Vital {
        [IO.File]::WriteAllText("$DataFolder\host.json", '{"lan": true}')
        $Main = Wait-Running '0.1.1' 5
        Assert-Equal (Wait-Role network).Parent $Main.Id 'The parent of network'
        Wait-HostLog 'Clients can connect.'
        $SignedIn = Test-SignedIn
        if ($SignedIn) { Assert-Equal (Wait-Role user-helper).Parent $Main.Id 'The parent of the user helper' }
        $Report = "$Out\rights-real-roles.txt"
        Start-Inspection $Report '-Now'
        [void](Wait-Until 'the report about the running programs' 60 { Test-Path $Report })
        $Lines = @(Get-Content $Report)
        $Lines | ForEach-Object { Write-Note "      $_" }
        $Network = @($Lines | Where-Object { $_ -like '*wr-connect-host.exe" network*' })
        $Agent = @($Lines | Where-Object { $_ -like '*wr-connect-host.exe" agent *' })
        Assert-Equal "$($Network.Count) $($Agent.Count)" '1 1' 'The number of network roles and agents'
        Assert-That $Network[0].StartsWith('host: account S-1-5-19, integrity S-1-16-4096, privileges SeChangeNotifyPrivilege, session 0,') 'Network has other rights.'
        Assert-That $Agent[0].StartsWith('host: account S-1-5-18, integrity S-1-16-16384,') 'The agent is not SYSTEM.'
        Assert-That (-not $Agent[0].Contains('session 0,')) 'The agent is not on the monitor.'
        Assert-That (-not $Agent[0].Contains('no-input')) 'The agent ignores input.'
        $Helper = @($Lines | Where-Object { $_ -like '*wr-connect-host.exe" user-helper *' })
        Assert-Equal $Helper.Count ([int]$SignedIn) 'The number of user helpers'
        if ($SignedIn) {
            Assert-That ($Helper[0] -match '^host: account S-1-(5-21|12-1)-') 'The user helper is not an ordinary user.'
            Assert-That (-not $Helper[0].Contains('session 0,')) 'The user helper is not on the monitor.'
            # Without UAC, and for the built-in Administrator, ordinary programs have all rights.
            $Uac = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System').EnableLUA
            if ($Uac -eq 0 -or $Helper[0] -match '^host: account S-1-5-21-[\d-]+-500,') {
                Write-Note '      This user has no ordinary rights to check the user helper for.'
            } else {
                Assert-That $Helper[0].Contains(', integrity S-1-16-8192,') 'The user helper does not have ordinary rights.'
            }
        } else { Write-Note '      Nobody is signed in, so there is no user helper to look at.' }
    }
    Invoke-Check 'a client with the key gets in, and one with another key does not' {
        $Done = Invoke-Client
        Assert-Equal "$($Done.Code) $($Done.Text)" '0 connected' 'What a client got'
        Wait-HostLog 'A client connected.'
        Wait-HostLog 'The client is disconnected.'
        $Done = Invoke-Client wrong
        Assert-That ($Done.Code -eq 1 -and $Done.Text.Contains('refused:')) 'A wrong key was not refused.'
    }
    Invoke-Check 'a role that is killed is back within 10 seconds, and the keeper sees no failure' {
        $Main = Wait-Running '0.1.1' 5
        foreach ($Role in @('agent', 'network') + @(if (Test-SignedIn) { 'user-helper' })) {
            $Old = (Wait-Role $Role).Id
            (Get-Process -Id $Old).Kill()
            [void](Wait-Role $Role $Old 10)
        }
        # The new one listens after it has started.
        [void](Wait-Until 'a client to connect again' 20 { (Invoke-Client).Code -eq 0 })
        Assert-Equal (Wait-Running '0.1.1' 5).Id $Main.Id 'The process number of main'
        Assert-Equal (Get-FailureCount 0) 0 'The number of failures'
    }
    Invoke-Check 'an agent that hangs when main is killed is ended by the next main' {
        $Main, $Agent = (Wait-Running '0.1.1' 5), (Wait-Role agent)
        $Mark = Get-LogMark
        [WrConnectTest.Native]::Suspend($Agent.Id)
        (Get-Process -Id $Main.Id).Kill()
        [void](Wait-Running '0.1.1' 30 $Mark)
        [void](Wait-Role agent $Agent.Id)
        Wait-HostLog 'of an earlier start.'
        Assert-Equal (Get-FailureCount $Mark) 1 'The number of failures'
    }
    Invoke-Check 'stopping the service ends all roles' {
        [void](Wait-Role agent)
        [void](Wait-Role network)
        $Mark = Get-LogMark
        # Waits until no program is left.
        Stop-Keeper 15
        Assert-Equal (Get-LogCount $Mark (Get-Text StoppedLate '0.1.1')) 0 'The number of late stops'
        Start-Keeper
        [void](Wait-Running '0.1.1' 30 $Mark)
        [void](Wait-Role agent)
        [void](Wait-Role network)
        $Place.RolesMark = Get-LogMark
    }

    # Played by a stand-in, but started by the host's own code, below the real keeper.
    Invoke-Check 'the host can start its network and agent roles' -Vital {
        Publish-StandIn '0.1.2' roles
        $script:Roles = @((Wait-RolesReport) -split '\r?\n')
        $Roles | ForEach-Object { Write-Note "      $_" }
        Assert-That (-not ($Roles -like 'failed: *')) 'A role could not be started.'
        [void](Wait-Log 0 (Get-Text Works '0.1.2') 60)
    }
    Invoke-Check 'the update left nothing of the real roles of the old version' {
        Assert-Equal @(Get-Hosts '0.1.1').Count 0 'The number of old programs'
        Assert-Equal (Get-LogCount $Place.RolesMark (Get-Text StoppedLate '0.1.1')) 0 'The number of late stops'
    }
    Invoke-Check 'network can use UDP, and the agent is in no job' {
        Assert-That ($Roles -contains 'network says: UDP works') 'Network cannot use UDP.'
        Assert-That ($Roles -match '^agent \d+ session \d+ in a job: False$') 'The agent is in a job.'
    }
    Invoke-Check 'the real host program starts with the rights of network' {
        $Line = "$($Roles -like 'real host as network: *')"
        Assert-That $Line 'It was not tried.'
        # Windows ends a program with an error like 0xc0000142 if one of its DLLs cannot load.
        # 0x1 means that it ran and got no first message, because its input was closed at once.
        Assert-That ($Line -like '*: 0x1') "It did not start as it should: $Line"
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
