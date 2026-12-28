# Builds the programs for the install test. Changes nothing outside -Work, so it runs anywhere.
#
# The shipped programs accept only the owner's keys and only GitHub, with no switch to change
# that. So this copies the repo to a throwaway folder and edits the copy: test keys, a server on
# this PC, version numbers and, for most tests, shorter times.
#
# Result, in <Work>\programs:
#   fast\host-0.1.0.exe  fast\host-0.1.1.exe    short times
#   real\host-0.1.0.exe  real\host-0.1.2.exe    the shipped times
#   and the keeper inside each, as keeper-<version>.exe
#   stand-in.exe  publish.exe  console-keeper.exe  firewall-rule.exe  connect.exe  main.testkey  backup.testkey
param(
    [Parameter(Mandatory)][string]$Work,
    # Only the fast programs, for selftest.ps1.
    [switch]$FastOnly
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Repo = (Resolve-Path "$PSScriptRoot\..\..").Path
$Triple = 'x86_64-pc-windows-msvc'
New-Item -ItemType Directory -Force $Work | Out-Null
$Work = (Resolve-Path $Work).Path
$Programs = "$Work\programs"
$Target = "$Work\target"

# Every edit of the throwaway copy: file, old text, new text. The commas keep them apart. Each old text must be there exactly
# once, so a change in the source shows up here and not as a strange test result.
$TestSource = @(
    ,@('crates\update\src\source.rs', '"https://github.com"', '"https://localhost:47443"')
)
# Separate, because the text they replace changes once the owner has made the real keys.
$TestKeys = @{
    main = 'RWQc4a7RjZaaPM4k6v4Yx8QowrNTX8k3DvXKYmYvlSspcwLDAs3hXBtA'
    backup = 'RWTHP8YYRQ0CaWQjuiXPBGXz53rd+JATw+RMXmN9oklTYzi7DsmXGKjz'
}
# cases.ps1 and the other scripts rely on these.
$ShortTimes = @(
    ,@('crates\update\src\contract.rs', 'READY_WITHIN: Duration = Duration::from_secs(2 * 60)', 'READY_WITHIN: Duration = Duration::from_secs(15)')
    ,@('crates\update\src\contract.rs', 'ALIVE_EVERY: Duration = Duration::from_secs(10)', 'ALIVE_EVERY: Duration = Duration::from_secs(2)')
    ,@('crates\update\src\contract.rs', 'SILENT_FOR: Duration = Duration::from_secs(25)', 'SILENT_FOR: Duration = Duration::from_secs(10)')
    ,@('crates\update\src\contract.rs', 'HEALTHY_AFTER: Duration = Duration::from_secs(5 * 60)', 'HEALTHY_AFTER: Duration = Duration::from_secs(20)')
    ,@('crates\update\src\contract.rs', 'CHECK_EVERY: Duration = Duration::from_secs(60)', 'CHECK_EVERY: Duration = Duration::from_secs(15)')
    ,@('crates\update\src\contract.rs', 'CHECK_RETRY: Duration = Duration::from_secs(60)', 'CHECK_RETRY: Duration = Duration::from_secs(5)')
    ,@('crates\update\src\contract.rs', 'INSTALL_AGAIN: Duration = Duration::from_secs(15 * 60)', 'INSTALL_AGAIN: Duration = Duration::from_secs(15)')
    ,@('crates\update\src\state.rs', 'BOTH_FAILED_WAIT: Duration = Duration::from_secs(10 * 60)', 'BOTH_FAILED_WAIT: Duration = Duration::from_secs(20)')
    ,@('crates\update\src\state.rs', 'RESTART_WAIT: Duration = Duration::from_secs(3)', 'RESTART_WAIT: Duration = Duration::from_secs(2)')
    ,@('crates\update\src\state.rs', 'LAST_TRY_WAIT: Duration = Duration::from_secs(17)', 'LAST_TRY_WAIT: Duration = Duration::from_secs(2)')
    ,@('crates\update\src\installed.rs', 'RETRY_FOR: Duration = Duration::from_secs(2 * 60)', 'RETRY_FOR: Duration = Duration::from_secs(15)')
    ,@('crates\update\src\installed.rs', 'RETRY_EVERY: Duration = Duration::from_secs(5)', 'RETRY_EVERY: Duration = Duration::from_secs(1)')
    ,@('crates\keeper\src\supervisor.rs', 'SAVE_AGAIN: Duration = Duration::from_secs(60)', 'SAVE_AGAIN: Duration = Duration::from_secs(5)')
    ,@('crates\keeper\src\supervisor.rs', 'LOOK_AGAIN: Duration = Duration::from_secs(60)', 'LOOK_AGAIN: Duration = Duration::from_secs(5)')
    # A download may still take 30 minutes, so a slow one makes the keeper fail on purpose.
    ,@('crates\keeper\src\supervisor.rs', 'CHECK_LIMIT: Duration = Duration::from_secs(60 * 60)', 'CHECK_LIMIT: Duration = Duration::from_secs(90)')
)

function Write-Text([string]$Path, [string]$Text) {
    [IO.File]::WriteAllText($Path, $Text, (New-Object Text.UTF8Encoding $false))
}

# Copies the files that git knows or would add, so uncommitted changes count too.
function New-Checkout([string]$Name, [object[]]$Edits) {
    $Copy = "$Work\$Name"
    if (Test-Path $Copy) { Remove-Item -Recurse -Force $Copy }
    $Files = & git -C $Repo -c core.quotepath=off ls-files --cached --others --exclude-standard
    if ($LASTEXITCODE -ne 0) { throw 'git could not list the files.' }
    foreach ($File in $Files) {
        if (-not (Test-Path -LiteralPath "$Repo\$File")) { continue }
        $To = "$Copy\$File"
        New-Item -ItemType Directory -Force (Split-Path $To) | Out-Null
        Copy-Item -LiteralPath "$Repo\$File" $To
    }
    foreach ($Edit in $Edits) {
        $Path = "$Copy\$($Edit[0])"
        $Text = [IO.File]::ReadAllText($Path)
        $Count = ($Text.Length - $Text.Replace($Edit[1], '').Length) / $Edit[1].Length
        if ($Count -ne 1) { throw "$($Edit[0]) has $Count times, not once: $($Edit[1])" }
        Write-Text $Path $Text.Replace($Edit[1], $Edit[2])
    }
    $Path = "$Copy\crates\update\src\keys.rs"
    foreach ($Name in $TestKeys.Keys) {
        $Text = [IO.File]::ReadAllText($Path)
        $Line = [regex]"(?m)^    ${Name}: `"[^`"]*`""
        if ($Line.Matches($Text).Count -ne 1) { throw "keys.rs does not have one $Name key." }
        Write-Text $Path $Line.Replace($Text, "    ${Name}: `"$($TestKeys[$Name])`"")
    }
    $Copy
}

# The same as the release command, apart from --locked: the new version numbers change Cargo.lock,
# but cargo keeps every other version in it. Cargo reads .cargo\config.toml from the folder it is
# started in, so it is started in the copy.
function Invoke-Build([string]$Copy, [string]$Manifest, [string]$Package) {
    $Flags = "target.$Triple.rustflags=['-C', 'link-arg=/Brepro', '-C', 'link-arg=/PDBALTPATH:%_PDB%']"
    Push-Location -LiteralPath $Copy
    try {
        & cargo build --release --manifest-path $Manifest --package $Package --target $Triple `
            --target-dir $Target --config $Flags --config "profile.release.strip='symbols'" `
            --config "profile.release.trim-paths='all'"
        if ($LASTEXITCODE -ne 0) { throw "Building $Package failed." }
    } finally {
        Pop-Location
    }
}

function Assert-Holds([string]$Program, [string]$Text, [bool]$Wanted) {
    $Bytes = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($Program))
    if ($Bytes.Contains($Text) -ne $Wanted) {
        throw "$Program was not built for the test: '$Text' should be in it: $Wanted"
    }
}

function Build-Hosts([string]$Copy, [string]$To, [string[]]$Versions) {
    New-Item -ItemType Directory -Force $To | Out-Null
    foreach ($Version in $Versions) {
        $Path = "$Copy\Cargo.toml"
        $Text = [IO.File]::ReadAllText($Path)
        $Line = [regex]'(?m)^version = "\d+\.\d+\.\d+"(?=\r?\nedition)'
        if ($Line.Matches($Text).Count -ne 1) { throw 'Cargo.toml does not have one version line.' }
        Write-Text $Path $Line.Replace($Text, "version = `"$Version`"")
        Invoke-Build $Copy $Path 'wr-connect-keeper'
        $env:WR_CONNECT_KEEPER_EXE = "$Built\wr-connect-keeper.exe"
        $env:WR_CONNECT_PROOF_EXE = "$Built\wr-connect-proof.exe"
        Invoke-Build $Copy $Path 'wr-connect-host'
        $env:WR_CONNECT_KEEPER_EXE = $null
        $env:WR_CONNECT_PROOF_EXE = $null
        $Title = & "$Built\wr-connect-keeper.exe" version
        if ("$Title" -ne "WR-Connect keeper $Version") { throw "Built the wrong version: $Title" }
        Assert-Holds "$Built\wr-connect-keeper.exe" 'https://localhost:47443' $true
        Assert-Holds "$Built\wr-connect-keeper.exe" 'https://github.com/landonbakken' $false
        Copy-Item "$Built\wr-connect-host.exe" "$To\host-$Version.exe"
        Copy-Item "$Built\wr-connect-keeper.exe" "$To\keeper-$Version.exe"
    }
}

$Built = "$Target\$Triple\release"
# These would replace or add to the flags in .cargo/config.toml.
foreach ($Name in 'RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS', 'CARGO_BUILD_RUSTFLAGS') {
    Remove-Item "env:$Name" -ErrorAction SilentlyContinue
}
$env:WR_CONNECT_RELEASE = '1'
try {
    $Fast = New-Checkout 'fast' ($TestSource + $ShortTimes)
    Invoke-Build $Fast "$Fast\proof\Cargo.toml" 'wr-connect-proof'
    Build-Hosts $Fast "$Programs\fast" '0.1.0', '0.1.1'
    # After the hosts, because these are not part of a release: they use the host's code, but do
    # not contain the keeper and the proof.
    $env:WR_CONNECT_RELEASE = $null
    Invoke-Build $Fast "$Fast\tests\install\tools\Cargo.toml" 'wr-connect-install-test'
    $env:WR_CONNECT_RELEASE = '1'
    foreach ($Name in 'stand-in', 'publish', 'console-keeper', 'firewall-rule', 'connect') {
        Copy-Item "$Built\$Name.exe" $Programs
    }
    Copy-Item "$Fast\crates\release\tests\keys\*.testkey" $Programs
    if (-not $FastOnly) {
        $Real = New-Checkout 'real' $TestSource
        Build-Hosts $Real "$Programs\real" '0.1.0', '0.1.2'
    }
} finally {
    $env:WR_CONNECT_RELEASE = $null
}
Get-ChildItem -Recurse -File $Programs | Select-Object Length, FullName | Format-Table -AutoSize
