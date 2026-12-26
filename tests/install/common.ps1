# What every part of the install test uses: checks, the keeper's log and state, releases and the
# update server. Changes nothing outside $Out and the folders in $Place, so selftest.ps1 can use
# it on any PC. Everything that needs a disposable PC is in machine.ps1.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# Set by whoever loads this file:
#   $Programs  the folder that build.ps1 filled
#   $Out       where all evidence goes, which the workflow uploads
#   $Place     what is tested: Program and Data (folders), Start, Stop, Keeper and Helpers
#              (script blocks; the last two return processes), Evidence (script block)
$Site = "$Out\site"
$ServerLog = "$Out\server.log"
$Results = New-Object Collections.ArrayList
$Server = $null
New-Item -ItemType Directory -Force $Site | Out-Null

# The keeper's log lines that are waited for. {0} is any value. check.ps1 looks each one up in
# the source, so that a changed text is found there and not as a wait that never ends.
$Texts = @{
    Installed      = 'Installed version {0}.'
    NotInstalled   = 'Version {0} was not installed. '
    Started        = 'Started version {0}.'
    Ready          = 'Version {0} is ready.'
    Works          = 'Version {0} works.'
    Failed         = 'Version {0} failed: '
    Switching      = 'Switching to version {0}.'
    StoppedLate    = 'Version {0} did not stop in time.'
    ServiceStopped = 'The service stopped.'
    NothingToRun   = 'There is no host to run. '
    CheckNeverEnds = 'An update check never ended.'
    KeeperFailed   = 'The keeper failed and will be restarted. '
    NotNewer       = 'Version {0} is not newer than the installed version '
    GivenUp        = 'is not newer than version {0}, which failed on this PC: '
    EndedByItself  = 'It ended by itself with code '
    NotReady       = 'It was not ready within '
    Silent         = 'It stopped responding for '
    HelperFailed   = 'The download helper failed with code {0}.'
    ServerError    = 'The update server answered with error {0}.'
    Unreachable    = 'The update server could not be reached (error {0}).'
    Untrusted      = 'The update server could not prove who it is.'
    BadRedirect    = 'The update server sent the download elsewhere in a way that is not allowed.'
    TooLarge       = 'The download is larger than allowed.'
    WrongKey       = "The release is not signed with either of this program's signing keys."
    WrongSignature = 'The release signature does not match the release manifest.'
    PackageLarger  = 'The downloaded update is larger than the '
    PackageCut     = 'The downloaded update is incomplete: '
    WrongHash      = 'The downloaded update does not match its SHA-256 in the manifest.'
    StateDamaged   = 'The saved update state is damaged at line '
    StateLocked    = 'The saved update state cannot be read: '
    StateNotSaved  = 'The update state could not be saved: '
    Unusable       = 'Installed version {0} cannot be used: '
    OwnerCorrected = '. That was corrected.'
    Renamed        = '. It was renamed to '
    CannotMove     = ', and cannot be moved: '
    UsedForNow     = 'is used for now.'
    LogMissing     = 'was missing and was made.'
}

function Get-Text([string]$Name, [string]$Value = '') {
    $Text = $Texts[$Name]
    if (-not $Text) { throw "There is no text called $Name." }
    # Up to the value if none was given.
    if ($Value -eq '' -and $Text.Contains('{0}')) { return $Text.Substring(0, $Text.IndexOf('{0}')) }
    $Text.Replace('{0}', $Value)
}

# --- Checks

function Write-Note([string]$Text) {
    Write-Host ('{0:HH:mm:ss}  {1}' -f (Get-Date), $Text)
}

function Assert-That($Condition, [string]$Problem) {
    if (-not $Condition) { throw $Problem }
}

function Assert-Equal($Actual, $Expected, [string]$What) {
    if ("$Actual" -cne "$Expected") { throw "$What is '$Actual', not '$Expected'." }
}

# Runs one named check and goes on whatever happens, unless -Vital: then the rest makes no sense
# without it. The odd parameter names keep clear of variables that the check itself uses.
function Invoke-Check([string]$CheckName, [scriptblock]$CheckBody, [switch]$Vital) {
    Write-Note "....  $CheckName"
    $CheckClock = [Diagnostics.Stopwatch]::StartNew()
    $CheckProblem = $null
    try {
        & $CheckBody | Out-Host
    } catch {
        $CheckProblem = "$($_.Exception.Message)"
        Write-Host "      at $($_.InvocationInfo.ScriptName | Split-Path -Leaf -ErrorAction SilentlyContinue) line $($_.InvocationInfo.ScriptLineNumber)"
        Write-Host $_.ScriptStackTrace
    }
    $Seconds = [int]$CheckClock.Elapsed.TotalSeconds
    $Word = if ($CheckProblem) { 'FAIL' } else { 'PASS' }
    [void]$Results.Add([pscustomobject]@{ Result = $Word; Seconds = $Seconds; Name = $CheckName; Problem = $CheckProblem })
    if (-not $CheckProblem) {
        Write-Note "PASS  $CheckName ($Seconds s)"
        return
    }
    Write-Note "FAIL  $CheckName ($Seconds s): $CheckProblem"
    if ($env:GITHUB_ACTIONS) {
        Write-Host ('::error title={0}::{1}' -f $CheckName, ($CheckProblem -replace '\r?\n', ' '))
    }
    try { Save-Evidence $CheckName } catch { Write-Note "The evidence could not be saved: $_" }
    if ($Vital) { throw "The rest was not run, because this failed: $CheckName" }
}
Set-Alias Check Invoke-Check

# Runs all checks of a script, then shows and saves the results. Returns the exit code.
function Invoke-Checks([string]$SetName, [scriptblock]$SetBody) {
    $SetProblem = $null
    try {
        & $SetBody | Out-Host
    } catch {
        $SetProblem = "$($_.Exception.Message)"
        Write-Note "STOPPED  $SetProblem"
        Write-Host $_.ScriptStackTrace
        [void]$Results.Add([pscustomobject]@{ Result = 'STOP'; Seconds = 0; Name = 'The remaining checks were not run'; Problem = $SetProblem })
    }
    try { Save-Evidence 'at the end' } catch { Write-Note "The evidence could not be saved: $_" }
    Stop-UpdateServer
    $Bad = @($Results | Where-Object Result -ne 'PASS')
    $Lines = @("$SetName`: $($Results.Count - $Bad.Count) passed, $($Bad.Count) did not", '')
    $Lines += $Results | ForEach-Object {
        $Line = '{0}  {1} ({2} s)' -f $_.Result, $_.Name, $_.Seconds
        if ($_.Problem) { "$Line`: $($_.Problem)" } else { $Line }
    }
    $Lines | Set-Content -Encoding UTF8 "$Out\results.txt"
    Write-Host ''
    $Lines | ForEach-Object { Write-Host $_ }
    if ($env:GITHUB_STEP_SUMMARY) {
        @('```text') + $Lines + @('```', '') | Add-Content -Encoding UTF8 $env:GITHUB_STEP_SUMMARY
    }
    if ($Bad.Count -or -not $Results.Count) { $global:LASTEXITCODE = 1; return 1 }
    0
}

# Copies everything that helps to understand a failure.
$EvidenceCount = 0
function Save-Evidence([string]$Why) {
    $script:EvidenceCount++
    $Folder = '{0}\evidence\{1:00} {2}' -f $Out, $EvidenceCount, ($Why -replace '[^\w .-]', '_')
    New-Item -ItemType Directory -Force $Folder | Out-Null
    Get-Date -Format 'yyyy-MM-dd HH:mm:ss' | Set-Content "$Folder\time.txt"
    # The second is the keeper's spare data folder.
    $Number = 0
    foreach ($Data in @($Place.Data, "$($Place.Program)\data") | Select-Object -Unique) {
        $Number++
        foreach ($File in 'state.json', 'logs\keeper.log', 'logs\keeper.old.log', 'logs\host.log', 'logs\host.old.log') {
            $Text = Read-Shared "$Data\$File"
            if ($null -ne $Text) {
                [IO.File]::WriteAllText("$Folder\data$Number-$(Split-Path -Leaf $File)", $Text)
            }
        }
    }
    foreach ($Tree in $Place.Program, $Place.Data) {
        if (Test-Path $Tree) {
            Get-ChildItem -Recurse -Force $Tree -ErrorAction SilentlyContinue |
                ForEach-Object { '{0:yyyy-MM-dd HH:mm:ss} {1,10} {2}' -f $_.LastWriteTime, $(if ($_.PSIsContainer) { '' } else { $_.Length }), $_.FullName } |
                Add-Content "$Folder\files.txt"
        }
    }
    Get-Processes | Format-List | Out-String -Width 300 | Set-Content "$Folder\processes.txt"
    & $Place.Evidence $Folder
    Write-Note "      Evidence: $Folder"
    Get-LogLines | Select-Object -Last 25 | ForEach-Object { Write-Host "      | $_" }
}

# --- Small helpers

function Wait-Until([string]$What, [double]$Seconds, [scriptblock]$Look) {
    $WaitClock = [Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        $Found = & $Look
        if ($Found) { return $Found }
        if ($WaitClock.Elapsed.TotalSeconds -ge $Seconds) {
            throw "Waited $Seconds seconds in vain for: $What"
        }
        Start-Sleep -Milliseconds 200
    }
}

# Runs a program with a time limit. Returns its exit code and everything it printed.
function Invoke-Program([string]$Exe, [string]$Words, [string]$Typed = '', [int]$Seconds = 180) {
    $Info = New-Object Diagnostics.ProcessStartInfo $Exe, $Words
    $Info.UseShellExecute = $false
    $Info.RedirectStandardInput = $true
    $Info.RedirectStandardOutput = $true
    $Info.RedirectStandardError = $true
    $Info.CreateNoWindow = $true
    $Clock = [Diagnostics.Stopwatch]::StartNew()
    # The pipe takes its encoding from the console as the program starts. UTF-8 there, as on
    # GitHub, would put a byte order mark before what is typed, which no keyboard sends.
    $Encoding = [Console]::InputEncoding
    try {
        [Console]::InputEncoding = New-Object Text.UTF8Encoding $false
        $Process = [Diagnostics.Process]::Start($Info)
    } finally { [Console]::InputEncoding = $Encoding }
    # Both at once, or a full pipe would stop the program.
    $Output = $Process.StandardOutput.ReadToEndAsync()
    $Errors = $Process.StandardError.ReadToEndAsync()
    $Process.StandardInput.Write($Typed)
    $Process.StandardInput.Close()
    $Name = "$(Split-Path -Leaf $Exe) $Words"
    if (-not $Process.WaitForExit($Seconds * 1000)) {
        $Process.Kill()
        [void]$Output.Wait(5000)
        throw "$Name did not finish in $Seconds seconds."
    }
    # A program it started may still hold the pipes.
    if (-not $Output.Wait(10000)) { throw "$Name ended, but something still holds its output." }
    [void]$Errors.Wait(10000)
    $Text = ($Output.Result.TrimEnd() + "`r`n" + $Errors.Result).Trim()
    Write-Host "      > $Name  (code $($Process.ExitCode), $([int]$Clock.Elapsed.TotalSeconds) s)"
    if ($Text) { $Text -split '\r?\n' | ForEach-Object { Write-Host "      | $_" } }
    [pscustomobject]@{ Code = $Process.ExitCode; Text = $Text; Seconds = $Clock.Elapsed.TotalSeconds }
}

# A file that may be in use or replaced at any moment. $null if it is not there.
function Read-Shared([string]$Path) {
    for ($Try = 1; ; $Try++) {
        try {
            $Stream = New-Object IO.FileStream $Path, 'Open', 'Read', 'ReadWrite, Delete'
            try { return (New-Object IO.StreamReader $Stream).ReadToEnd() } finally { $Stream.Dispose() }
        } catch {
            if (-not [IO.File]::Exists($Path)) { return $null }
            if ($Try -ge 10) { throw }
            Start-Sleep -Milliseconds 100
        }
    }
}

# --- The keeper and its hosts

# Programs that run from the tested folder.
function Get-Processes {
    Get-CimInstance Win32_Process |
        Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith("$($Place.Program)\", 'OrdinalIgnoreCase') } |
        Select-Object @{ n = 'Id'; e = { $_.ProcessId } }, @{ n = 'Parent'; e = { $_.ParentProcessId } },
            @{ n = 'Path'; e = { $_.ExecutablePath } }, CommandLine, SessionId, CreationDate
}

function Get-Hosts([string]$Version = '') {
    $Folder = "$($Place.Program)\versions\$Version".TrimEnd('\') + '\'
    @(Get-Processes | Where-Object { $_.Path.StartsWith($Folder, 'OrdinalIgnoreCase') })
}

# The one that the keeper starts. It starts the others, which are the host's roles.
function Get-Mains { @(Get-Hosts | Where-Object { $_.CommandLine -match '" run$' }) }

function Get-LogLines {
    $Text = Read-Shared "$($Place.Data)\logs\keeper.log"
    if ($null -eq $Text) { return @() }
    @($Text -split '\r?\n' | Where-Object { $_ })
}

# Remembers where the log ends now, so that only later lines count.
function Get-LogMark { @(Get-LogLines).Count }

function Get-LogSince([int]$Mark) {
    $Lines = @(Get-LogLines)
    # A new log after a reinstall is shorter.
    if ($Lines.Count -lt $Mark) { $Mark = 0 }
    @($Lines | Select-Object -Skip $Mark)
}

# Waits for a line with any of these texts, and returns it.
function Wait-Log([int]$Mark, [string[]]$Wanted, [double]$Seconds) {
    Wait-Until "'$($Wanted -join "' or '")' in the keeper's log" $Seconds {
        Get-LogSince $Mark | Where-Object { $Line = $_; $Wanted | Where-Object { $Line.Contains($_) } } |
            Select-Object -First 1
    }
}

function Get-LogCount([int]$Mark, [string]$Wanted) {
    @(Get-LogSince $Mark | Where-Object { $_.Contains($Wanted) }).Count
}

# How often a version failed, or any version.
function Get-FailureCount([int]$Mark, [string]$Version = '') {
    $Which = if ($Version) { [regex]::Escape($Version) } else { '[\d.]+' }
    @(Get-LogSince $Mark | Where-Object { $_ -match "^.{19} Version $Which failed: " }).Count
}

# The time at the start of a log line.
function Get-LogTime([string]$Line) {
    [datetime]::ParseExact($Line.Substring(0, 19), 'yyyy-MM-dd HH:mm:ss', [cultureinfo]::InvariantCulture)
}

function Get-State {
    $Text = Read-Shared "$($Place.Data)\state.json"
    if ($null -eq $Text) { return $null }
    $Text | ConvertFrom-Json
}

# Waits until this version runs and is ready, with one keeper and one main, and nothing of any other
# version. Returns main.
function Wait-Running([string]$Version, [double]$Seconds, [int]$Mark = 0) {
    [void](Wait-Log $Mark (Get-Text Ready $Version) $Seconds)
    Wait-Until "only version $Version running" 20 {
        $Mains = @(Get-Mains)
        $Others = @(Get-Hosts | Where-Object { $_.Path -notlike "*\versions\$Version\*" })
        $State = Get-State
        if ($Mains.Count -eq 1 -and -not $Others.Count -and @(& $Place.Keeper).Count -eq 1 -and $State -and
            $State.current -eq $Version) { $Mains[0] }
    }
}

function Assert-State([string]$Current, [string]$Previous, [string]$Proven, [string]$RolledBack = '') {
    $State = Get-State
    Assert-That $State 'There is no state.json.'
    Assert-Equal $State.format 1 'format'
    Assert-Equal $State.current $Current 'current'
    Assert-Equal $State.previous $Previous 'previous'
    Assert-Equal $State.proven $Proven 'proven'
    $GivenUp = if ($State.rolled_back) { $State.rolled_back.version } else { '' }
    Assert-Equal $GivenUp $RolledBack 'rolled_back'
}

function Assert-NoLeftovers {
    Assert-That (-not (Test-Path "$($Place.Program)\wr-connect-host.exe.new")) 'A download was left behind.'
}

# --- Releases and the update server

function Start-UpdateServer([string]$Certificate = 'trusted') {
    Stop-UpdateServer
    $Pfx = "$Out\$Certificate.pfx"
    if (-not (Test-Path $Pfx)) { New-TestCertificate $Certificate }
    $Before = @(Get-ServerLines).Count
    $Words = "-NoProfile -ExecutionPolicy Bypass -File `"$PSScriptRoot\server.ps1`" -Site `"$Site`" -Pfx `"$Pfx`" -LogFile `"$ServerLog`""
    $script:Server = Start-Process powershell.exe $Words -PassThru -WindowStyle Hidden `
        -RedirectStandardError "$Out\server-errors.txt" -RedirectStandardOutput "$Out\server-output.txt"
    [void](Wait-Until 'the update server' 60 {
        if ($Server.HasExited) { throw "The update server ended: $(Read-Shared "$Out\server-errors.txt")" }
        @(Get-ServerLines | Select-Object -Skip $Before | Where-Object { $_ -like '*|ready|*' }).Count
    })
}

function Stop-UpdateServer {
    if ($Server -and -not $Server.HasExited) {
        $Server.Kill()
        $Server.WaitForExit()
    }
    $script:Server = $null
}

# A certificate for localhost, made in memory and saved to files. No certificate store is used:
# machine.ps1 makes the disposable PC trust it.
function New-TestCertificate([string]$Name) {
    $Rsa = [Security.Cryptography.RSA]::Create(2048)
    $Request = New-Object Security.Cryptography.X509Certificates.CertificateRequest `
        "CN=WR-Connect install test ($Name)", $Rsa, ([Security.Cryptography.HashAlgorithmName]::SHA256), ([Security.Cryptography.RSASignaturePadding]::Pkcs1)
    $Names = New-Object Security.Cryptography.X509Certificates.SubjectAlternativeNameBuilder
    $Names.AddDnsName('localhost')
    $Request.CertificateExtensions.Add($Names.Build())
    $Uses = New-Object Security.Cryptography.OidCollection
    [void]$Uses.Add((New-Object Security.Cryptography.Oid '1.3.6.1.5.5.7.3.1'))
    $Request.CertificateExtensions.Add((New-Object Security.Cryptography.X509Certificates.X509EnhancedKeyUsageExtension $Uses, $false))
    $Now = [DateTimeOffset]::UtcNow
    $Certificate = $Request.CreateSelfSigned($Now.AddDays(-1), $Now.AddDays(2))
    [IO.File]::WriteAllBytes("$Out\$Name.pfx", $Certificate.Export('Pfx', 'test'))
    [IO.File]::WriteAllBytes("$Out\$Name.cer", $Certificate.Export('Cert'))
}

# See server.cs. No words means that it works.
function Set-ServerMode([string]$Mode = '') {
    [IO.File]::WriteAllText("$Site\mode.new", $Mode)
    Move-Item -Force "$Site\mode.new" "$Site\mode.txt"
}

function Publish-Program([string]$Version, [string]$Program, [string]$Fault = '', [string]$Key = "$Programs\main.testkey") {
    $Done = Invoke-Program "$Programs\publish.exe" "release `"$Site`" `"$Key`" $Version `"$Program`" $Fault"
    Assert-Equal $Done.Code 0 "The exit code of publishing $Version"
}

# Publishes a stand-in host that behaves in one of the ways in tools\src\bin\stand-in.rs.
function Publish-StandIn([string]$Version, [string]$Behaviour, [string]$Fault = '', [string]$Key = "$Programs\main.testkey", [int]$Size = 0) {
    $Program = New-StandIn $Behaviour $Size
    Publish-Program $Version $Program $Fault $Key
}

function New-StandIn([string]$Behaviour, [int]$Size = 0) {
    New-Item -ItemType Directory -Force "$Out\stand-ins" | Out-Null
    $Program = "$Out\stand-ins\$Behaviour-$Size.exe"
    if (-not (Test-Path $Program)) {
        $Done = Invoke-Program "$Programs\publish.exe" "stand-in `"$Programs\stand-in.exe`" `"$Program`" $Behaviour $Size"
        Assert-Equal $Done.Code 0 'The exit code of making a stand-in'
    }
    $Program
}

function Get-ServerLines {
    $Text = Read-Shared $ServerLog
    if ($null -eq $Text) { return @() }
    @($Text -split '\r?\n' | Where-Object { $_ })
}

# The times at which the keeper asked the file server for a file of a release.
function Get-Downloads([string]$Version, [string]$File = 'wr-connect-host.exe') {
    @(Get-ServerLines | Where-Object { $_ -like "*|asked|files|/v$Version/$File[?]*" } |
        ForEach-Object { [datetime]::ParseExact($_.Substring(0, 23), 'yyyy-MM-dd HH:mm:ss.fff', [cultureinfo]::InvariantCulture) })
}
