# The parts of the install test that change the PC: certificate, user account, installer and
# service. Refuses to load anywhere but on a disposable GitHub-hosted runner.
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\guard.ps1"

# Set by the workflow.
$Programs = $env:TEST_PROGRAMS
$Out = $env:TEST_OUT
$ProgramFolder = "$env:ProgramFiles\WR-Connect"
$DataFolder = "$env:ProgramData\WR-Connect"
$KeeperExe = "$ProgramFolder\wr-connect-keeper.exe"
$Place = @{
    Program  = $ProgramFolder
    Data     = $DataFolder
    # The helper is the same program, started by the keeper.
    Keeper   = { $K = @(Get-Processes | Where-Object Path -eq $KeeperExe); $K | Where-Object { $K.Id -notcontains $_.Parent } }
    Helpers  = { $K = @(Get-Processes | Where-Object Path -eq $KeeperExe); $K | Where-Object { $K.Id -contains $_.Parent } }
    Start    = { Start-Keeper }
    Stop     = { Stop-Keeper }
    Evidence = { param($Folder) Save-MachineEvidence $Folder }
}
. "$PSScriptRoot\common.ps1"
Add-Type -Path "$PSScriptRoot\native.cs"
# Lets this administrator end programs of SYSTEM.
[Diagnostics.Process]::EnterDebugMode()
$TestBegan = Get-Date
[void](Start-Transcript "$Out\output.txt")

function Save-MachineEvidence([string]$Folder) {
    foreach ($Words in 'queryex', 'qc', 'qfailure', 'qfailureflag', 'sdshow') {
        & sc.exe $Words WR-Connect | Add-Content "$Folder\service.txt"
    }
    Get-KeeperEvents | Select-Object -Last 60 | Out-String -Width 300 | Set-Content "$Folder\events-system.txt"
    Get-ApplicationEvents | ForEach-Object { "$($_.TimeGenerated) $($_.ReplacementStrings -join ' ')" } |
        Set-Content "$Folder\events-application.txt"
    foreach ($Tree in $ProgramFolder, $DataFolder) {
        if (Test-Path $Tree) { & icacls.exe $Tree /T /C /Q | Add-Content "$Folder\permissions.txt" }
    }
}

# What Windows' service manager wrote about this service, such as crashes.
function Get-KeeperEvents([datetime]$Since = $TestBegan) {
    @(Get-WinEvent -FilterHashtable @{ LogName = 'System'; ProviderName = 'Service Control Manager'; StartTime = $Since } -ErrorAction SilentlyContinue |
        Where-Object { $_.Message -like '*WR-Connect*' } | Sort-Object RecordId | Select-Object TimeCreated, Id, Message)
}

# What the keeper itself wrote. It has no registered source, so its text is a "replacement string".
function Get-ApplicationEvents {
    @(Get-EventLog -LogName Application -Source WR-Connect -After $TestBegan -ErrorAction SilentlyContinue)
}

# --- The service

function Get-KeeperService {
    Get-CimInstance Win32_Service -Filter "Name = 'WR-Connect'"
}

function Start-Keeper {
    $Done = Invoke-Program sc.exe 'start WR-Connect'
    # 1056: Windows has just started it by itself.
    Assert-That ($Done.Code -in 0, 1056) 'The service could not be started.'
    [void](Wait-Until 'the service to run' 30 { (Get-KeeperService).State -eq 'Running' })
}

# Returns how many seconds it took until nothing of it ran any more.
function Stop-Keeper([double]$Seconds = 30) {
    $Clock = [Diagnostics.Stopwatch]::StartNew()
    $Done = Invoke-Program sc.exe 'stop WR-Connect'
    Assert-Equal $Done.Code 0 'The exit code of stopping the service'
    [void](Wait-Until 'the service to stop, with all its programs' $Seconds {
        (Get-KeeperService).State -eq 'Stopped' -and -not @(Get-Processes).Count
    })
    Write-Note "      Stopped in $([math]::Round($Clock.Elapsed.TotalSeconds, 1)) seconds."
}

# Restarts after 5 seconds, from the third time on after 30, also after an error that is not a crash.
function Test-Recovery {
    $Actions = (& sc.exe qfailure WR-Connect) -join "`n"
    $Delays = [regex]::Matches($Actions, 'RESTART -- Delay = (\d+) milliseconds') | ForEach-Object { $_.Groups[1].Value }
    # Read as stored, because sc.exe lays this one out differently from the rest.
    $Flag = (Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Services\WR-Connect').PSObject.Properties['FailureActionsOnNonCrashFailures']
    ($Delays -join ' ') -eq '5000 5000 30000' -and $Actions -match 'RESET_PERIOD \(in seconds\)\s*: 86400' -and
        $Flag -and $Flag.Value -eq 1
}

function Assert-Service {
    $Service = Get-KeeperService
    Assert-That $Service 'There is no service.'
    Assert-Equal $Service.State 'Running' 'State'
    Assert-Equal $Service.StartMode 'Auto' 'StartMode'
    Assert-Equal $Service.StartName 'LocalSystem' 'StartName'
    Assert-Equal $Service.ServiceType 'Own Process' 'ServiceType'
    Assert-Equal $Service.PathName "`"$KeeperExe`" service" 'PathName'
    Assert-Equal $Service.DisplayName 'WR-Connect' 'DisplayName'
    $Key = Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Services\WR-Connect'
    Assert-That (-not ($Key.PSObject.Properties['DelayedAutostart'] -and $Key.DelayedAutostart)) 'It starts late.'
    Assert-That (Test-Recovery) "The recovery settings are wrong: $((& sc.exe qfailure WR-Connect) -join ' ')"
}

# --- The installer

function Install-Host([string]$Version = '0.1.0', [string]$Set = 'fast') {
    $Done = Invoke-Program "$Programs\$Set\host-$Version.exe" 'install --silent' -Seconds 240
    Assert-Equal $Done.Code 0 'The exit code of the installer'
    $Done
}

function Uninstall-Host([string]$Version = '0.1.0') {
    $Done = Invoke-Program "$Programs\fast\host-$Version.exe" 'uninstall --silent' -Seconds 240
    Assert-Equal $Done.Code 0 'The exit code of the uninstaller'
    $Done
}

# The start of most scripts: a working server that has 0.1.0, and 0.1.0 installed and proven.
function Initialize-Install {
    Invoke-Check 'set up: test server, install 0.1.0, wait until it is proven' -Vital {
        Add-TestTrust
        Start-UpdateServer
        Publish-Program '0.1.0' "$Programs\fast\host-0.1.0.exe"
        [void](Install-Host)
        [void](Wait-Running '0.1.0' 60)
        [void](Wait-Log 0 (Get-Text Works '0.1.0') 60)
    }
}

# The PC trusts the certificate of the test server from now on.
function Add-TestTrust {
    Assert-DisposableRunner
    if (-not (Test-Path "$Out\trusted.cer")) { New-TestCertificate trusted }
    [void](Import-Certificate "$Out\trusted.cer" -CertStoreLocation Cert:\LocalMachine\Root)
}

# --- Permissions

$TrustedOwners = 'S-1-5-32-544', 'S-1-5-18'

# Everything in the folder belongs to administrators or SYSTEM, who alone may change it.
# $UsersRead says whether ordinary users may read and run it.
function Assert-Permissions([string]$Folder, [bool]$UsersRead) {
    $Sid = [Security.Principal.SecurityIdentifier]
    Assert-That (Get-Acl $Folder).AreAccessRulesProtected "$Folder takes permissions from its parent."
    foreach ($Item in @(Get-Item -Force $Folder) + @(Get-ChildItem -Recurse -Force $Folder)) {
        $Path = $Item.FullName
        # A log or a download can go at any moment.
        try { $Acl = Get-Acl -LiteralPath $Path } catch { if (Test-Path -LiteralPath $Path) { throw } else { continue } }
        $Owner = $Acl.GetOwner($Sid).Value
        Assert-That ($Owner -in $TrustedOwners) "$Path belongs to $Owner."
        $Full = @()
        foreach ($Rule in $Acl.GetAccessRules($true, $true, $Sid)) {
            $Who = $Rule.IdentityReference.Value
            $What = "$Path gives $Who $($Rule.AccessControlType) $($Rule.FileSystemRights)"
            Assert-Equal $Rule.AccessControlType 'Allow' $What
            if ($Who -in $TrustedOwners) {
                Assert-Equal $Rule.FileSystemRights 'FullControl' $What
                $Full += $Who
            } else {
                # 0x1200a9 is read and execute.
                Assert-That ($UsersRead -and $Who -eq 'S-1-5-32-545' -and [int]$Rule.FileSystemRights -eq 0x1200a9) $What
            }
        }
        Assert-Equal @($Full | Select-Object -Unique).Count 2 "The number of accounts with full rights to $Path"
    }
}

# An ordinary account without any administrator rights.
$TestUser = 'wr-connect-test'
$TestPassword = "Aa1!$([guid]::NewGuid())"
function New-TestUser {
    Assert-DisposableRunner
    [void](New-LocalUser $TestUser -Password (ConvertTo-SecureString $TestPassword -AsPlainText -Force))
    Add-LocalGroupMember -SID 'S-1-5-32-545' -Member $TestUser
}

function Invoke-AsUser([string]$Action, [string]$Path) {
    [WrConnectTest.Native]::TryAs($TestUser, $TestPassword, $Action, $Path)
}

function Set-UserOwner([string]$Path) {
    $Done = Invoke-Program icacls.exe "`"$Path`" /setowner $TestUser"
    Assert-Equal $Done.Code 0 'The exit code of changing the owner'
    $Done = Invoke-Program icacls.exe "`"$Path`" /grant $TestUser`:(OI)(CI)F"
    Assert-Equal $Done.Code 0 'The exit code of changing the permissions'
}

# Runs inspect.ps1 as SYSTEM, in the background. Its file appears when it is done.
function Start-Inspection([string]$OutFile, [string]$More = '') {
    $Words = "-NoProfile -ExecutionPolicy Bypass -File `"$PSScriptRoot\inspect.ps1`" -OutFile `"$OutFile`" $More"
    $Action = New-ScheduledTaskAction -Execute powershell.exe -Argument $Words
    $Who = New-ScheduledTaskPrincipal -UserId S-1-5-18 -LogonType ServiceAccount -RunLevel Highest
    [void](Register-ScheduledTask 'install-test-inspect' -Action $Action -Principal $Who -Force)
    Start-ScheduledTask 'install-test-inspect'
}
