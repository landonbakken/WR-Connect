# Looks for mistakes in the install test's own files. Changes nothing, so it runs on any PC.
$ErrorActionPreference = 'Stop'
$Repo = (Resolve-Path "$PSScriptRoot\..\..").Path
$Problems = New-Object Collections.ArrayList
function Add-Problem([string]$Text) { [void]$Problems.Add($Text); Write-Host "PROBLEM  $Text" }

# These change nothing outside a folder they are given. Every other script must load guard.ps1
# before it does anything else.
$Harmless = 'guard.ps1', 'check.ps1', 'build.ps1', 'server.ps1', 'common.ps1', 'cases.ps1', 'selftest.ps1', 'inspect.ps1'
$Changing = 'sc.exe', 'icacls.exe', 'New-LocalUser', 'Add-LocalGroupMember', 'Import-Certificate', 'New-SelfSignedCertificate',
    'Register-ScheduledTask', 'Start-ScheduledTask', 'Start-Service', 'Stop-Service', 'Restart-Service', 'Set-Service', 'New-Service',
    'Set-Acl', 'Set-ItemProperty', 'New-ItemProperty', 'reg.exe', 'netsh', 'New-NetFirewallRule', 'Set-MpPreference'

$Scripts = Get-ChildItem "$PSScriptRoot\*.ps1"
$Trees = @{}
foreach ($Script in $Scripts) {
    $Tokens = $Errors = $null
    $Trees[$Script.Name] = [Management.Automation.Language.Parser]::ParseFile($Script.FullName, [ref]$Tokens, [ref]$Errors)
    foreach ($Problem in $Errors) { Add-Problem "$($Script.Name) line $($Problem.Extent.StartLineNumber): $($Problem.Message)" }
    # Windows PowerShell misreads other letters in a file without a mark at its start.
    if ([IO.File]::ReadAllText($Script.FullName) -match '[^\x00-\x7f]') { Add-Problem "$($Script.Name) has a letter that is not ASCII." }
}
function Find-Commands($Tree) {
    $Tree.FindAll({ $args[0] -is [Management.Automation.Language.CommandAst] }, $true)
}

foreach ($Name in $Trees.Keys) {
    $Statements = @($Trees[$Name].EndBlock.Statements)
    if ($Name -in $Harmless) {
        foreach ($Command in Find-Commands $Trees[$Name]) {
            if ($Command.GetCommandName() -in $Changing) { Add-Problem "$Name uses $($Command.GetCommandName()), but has no guard." }
        }
    } elseif ($Statements[0].Extent.Text -ne "`$ErrorActionPreference = 'Stop'" -or $Statements[1].Extent.Text -ne '. "$PSScriptRoot\guard.ps1"') {
        Add-Problem "$Name does not load guard.ps1 first."
    }
}

# Every command and every text must exist, because most scripts cannot be tried on another PC.
$Own = foreach ($Tree in $Trees.Values) {
    $Tree.FindAll({ $args[0] -is [Management.Automation.Language.FunctionDefinitionAst] }, $true) | ForEach-Object Name
}
$TextNames = $null
foreach ($Assignment in $Trees['common.ps1'].FindAll({ $args[0] -is [Management.Automation.Language.AssignmentStatementAst] }, $false)) {
    if ($Assignment.Left.Extent.Text -eq '$Texts') { $TextNames = & ([scriptblock]::Create($Assignment.Right.Extent.Text)) }
}
if (-not $TextNames) { Add-Problem 'common.ps1 has no $Texts.'; $TextNames = @{} }
foreach ($Name in $Trees.Keys) {
    foreach ($Command in Find-Commands $Trees[$Name]) {
        $Word = $Command.GetCommandName()
        if (-not $Word -or $Word -match '[\\/]') { continue }
        $At = "$Name line $($Command.Extent.StartLineNumber)"
        if ($Word -notin $Own -and $Word -notin 'cargo', 'git' -and -not (Get-Command $Word -ErrorAction SilentlyContinue)) { Add-Problem "${At}: there is no command $Word." }
        if ($Word -eq 'Get-Text' -and -not $TextNames.ContainsKey($Command.CommandElements[1].Extent.Text)) {
            Add-Problem "${At}: there is no text $($Command.CommandElements[1].Extent.Text)."
        }
    }
}

# The keeper's texts, with Rust's joined lines put together.
$Source = (Get-ChildItem -Recurse "$Repo\crates\keeper\src", "$Repo\crates\update\src" -Filter *.rs |
        ForEach-Object { [IO.File]::ReadAllText($_.FullName) }) -join "`n"
$Source = [regex]::Replace($Source, '\\\r?\n\s*', '')
foreach ($Name in $TextNames.Keys) {
    $Pattern = [regex]::Escape($TextNames[$Name]).Replace('\{0}', '(\{[^}]*\}|[\d.]+)')
    if ($Source -notmatch $Pattern) { Add-Problem "The keeper never says: $($TextNames[$Name])" }
}

# The guard must refuse here even if somebody sets every variable.
$Saved = @{}
$Fakes = @{ GITHUB_ACTIONS = 'true'; RUNNER_ENVIRONMENT = 'github-hosted'; ImageOS = 'win25'; CI = 'true' }
$OnRunner = $env:RUNNER_ENVIRONMENT -eq 'github-hosted'
foreach ($Name in $Fakes.Keys) { $Saved[$Name] = [Environment]::GetEnvironmentVariable($Name) }
try {
    if (-not $OnRunner) { foreach ($Name in $Fakes.Keys) { [Environment]::SetEnvironmentVariable($Name, $Fakes[$Name]) } }
    $Answer = 'allowed'
    try { & "$PSScriptRoot\guard.ps1" } catch { $Answer = "$_" }
} finally {
    foreach ($Name in $Saved.Keys) { [Environment]::SetEnvironmentVariable($Name, $Saved[$Name]) }
}
Write-Host "Guard: $Answer"
if ($OnRunner -ne ($Answer -eq 'allowed')) { Add-Problem 'The guard gave the wrong answer.' }

# The C# parts, on things that belong to this script.
Add-Type -Path "$PSScriptRoot\server.cs"
Add-Type -Path "$PSScriptRoot\native.cs"
$Rights = [WrConnectTest.Native]::DescribeProcess($PID)
if ($Rights -notmatch '^account S-1-[\d-]+, integrity S-1-16-\d+, privileges .*SeChangeNotifyPrivilege') { Add-Problem "The rights of this program: $Rights" }
$Folder = Join-Path ([IO.Path]::GetTempPath()) "wr-connect-check-$PID"
[void](New-Item -ItemType Directory $Folder)
$Held = [WrConnectTest.Native]::HoldFolder($Folder)
$Moved = $true
try { [IO.Directory]::Move($Folder, "$Folder-moved") } catch { $Moved = $false }
$Held.Dispose()
if ($Moved) { Add-Problem 'A folder that is held open could be renamed.'; $Folder = "$Folder-moved" }
[IO.Directory]::Delete($Folder)

# Scripts that the workflow starts.
$Workflow = [IO.File]::ReadAllText("$Repo\.github\workflows\host-install.yml")
$Sets = [regex]::Match($Workflow, "(?m)^\s+set: .*?'\[(.+?)\]'").Groups[1].Value
$Named = @([regex]::Matches($Sets, '"([^"]+)"') | ForEach-Object { "$($_.Groups[1].Value).ps1" })
$Expected = @($Scripts.Name | Where-Object { $_ -notin $Harmless -and $_ -ne 'machine.ps1' })
if (Compare-Object $Named $Expected) { Add-Problem "The workflow runs $Named, but there are $Expected." }
foreach ($Use in [regex]::Matches($Workflow, 'uses: (\S+)')) {
    if ($Use.Groups[1].Value -notmatch '@[0-9a-f]{40}$') { Add-Problem "$($Use.Groups[1].Value) is not pinned to a commit." }
}

Write-Host "$($Scripts.Count) scripts, $($TextNames.Count) texts, $($Problems.Count) problems"
exit [int]($Problems.Count -gt 0)
