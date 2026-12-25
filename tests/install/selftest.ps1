# Tries the test's own scripts, its server and its stand-ins on any PC, before GitHub does. The
# real supervisor runs as an ordinary program in a folder below -Work. Nothing is installed: no
# service, no certificate store, no administrator rights. Run build.ps1 -FastOnly first.
param(
    [Parameter(Mandatory)][string]$Work,
    [ValidateSet('Server', 'Refusals', 'Rollbacks', 'Kills')]
    [string[]]$Only = @('Server', 'Refusals', 'Rollbacks', 'Kills')
)
$ErrorActionPreference = 'Stop'
$Work = (Resolve-Path $Work).Path
$Programs = "$Work\programs"
$Out = "$Work\selftest"
if (Test-Path $Out) { Remove-Item -Recurse -Force $Out }
$Place = @{
    Program  = "$Out\program"
    Data     = "$Out\data"
    # The outer process plays Windows, which starts a keeper that ended again.
    Keeper   = { Get-CimInstance Win32_Process -Filter "Name = 'console-keeper.exe'" | Where-Object { $_.CommandLine -like '* inner' } | Select-Object @{ n = 'Id'; e = { $_.ProcessId } } }
    Helpers  = { Get-CimInstance Win32_Process -Filter "Name = 'curl.exe'" | Where-Object { $_.CommandLine -like '*https://localhost:47443/*' } | Select-Object @{ n = 'Id'; e = { $_.ProcessId } } }
    Start    = {
        Remove-Item "$($Place.Program)\stop" -ErrorAction SilentlyContinue
        $script:Outer = Start-Process "$Programs\console-keeper.exe" "`"$($Place.Program)`" `"$($Place.Data)`"" -PassThru -WindowStyle Hidden
    }
    Stop     = {
        [IO.File]::WriteAllText("$($Place.Program)\stop", '')
        if (-not $Outer.WaitForExit(20000)) { throw 'The keeper did not stop.' }
    }
    Evidence = { param($Folder) }
}
$Outer = $null
. "$PSScriptRoot\common.ps1"
. "$PSScriptRoot\cases.ps1"

# Only 0.1.0 is there, as after a first install.
function Reset-Place {
    if ($Outer -and -not $Outer.HasExited) { & $Place.Stop }
    foreach ($Folder in $Place.Program, $Place.Data) {
        if (Test-Path $Folder) { Remove-Item -Recurse -Force $Folder }
    }
    Remove-Item "$Site\*" -Recurse -Force
    New-Item -ItemType Directory "$($Place.Data)\logs", "$($Place.Program)\versions\0.1.0" | Out-Null
    $HostExe = "$($Place.Program)\versions\0.1.0\wr-connect-host.exe"
    Copy-Item "$Programs\fast\host-0.1.0.exe" $HostExe
    [IO.File]::WriteAllText("$($Place.Program)\versions\0.1.0\host.sha256", (Get-FileHash $HostExe).Hash.ToLower())
    & $Place.Start
    [void](Wait-Running '0.1.0' 30)
}

# What curl gets from the server: its exit code, and how many bytes.
function Get-WithCurl([string]$Mode, [string]$Words = '') {
    Set-ServerMode $Mode
    $Url = 'https://localhost:47443/landonbakken/WR-Connect/releases/latest/download/wr-connect-host.exe'
    $Done = Invoke-Program curl.exe "-q -s -S -k -f -L --proto-redir =https --max-time 4 -w %{num_redirects}|%{size_download} -o `"$Out\got.bin`" $Words $Url"
    "$($Done.Code)|" + ($Done.Text -split '\r?\n')[0]
}

try {
    $Code = Invoke-Checks 'Self-test of the install test' {
        Invoke-Check 'the update server starts' -Vital { Start-UpdateServer }
        if ($Only -contains 'Server') {
            Invoke-Check 'what is typed to a program arrives as it is, also on a UTF-8 console' {
                $Before = [Console]::InputEncoding
                try {
                    [Console]::InputEncoding = [Text.Encoding]::UTF8
                    $Read = '$In = New-Object IO.MemoryStream; [Console]::OpenStandardInput().CopyTo($In); [BitConverter]::ToString($In.ToArray())'
                    $Done = Invoke-Program powershell.exe "-NoProfile -Command `"$Read`"" "y`r`n"
                } finally { [Console]::InputEncoding = $Before }
                Assert-Equal $Done.Text '79-0D-0A' 'What arrived'
            }
            Invoke-Check 'the server sends files the way GitHub does, and with every fault' {
                Assert-That ((Get-WithCurl '') -like '22|*') 'An unpublished file was sent.'
                Publish-StandIn '9.0.0' good
                $Size = (Get-Item (New-StandIn good)).Length
                Assert-Equal (Get-WithCurl '') "0|2|$Size" 'A good download'
                Assert-Equal (Get-FileHash "$Out\got.bin").Hash (Get-FileHash (New-StandIn good)).Hash 'The hash'
                Assert-Equal (Get-WithCurl 'short wr-connect-host.exe') "0|2|$([math]::Floor($Size / 2))" 'A short download'
                $File = 'wr-connect-host.exe'
                Assert-That ((Get-WithCurl "slow $File 100") -like '28|*') 'The slow download was not slow.'
                Assert-That ((Get-WithCurl "stall $File") -like '28|*') 'The stalled download did not stall.'
                Assert-That ((Get-WithCurl "cut $File") -match '^(18|56)\|') 'The cut download was not cut.'
                Assert-That ((Get-WithCurl "plain $File") -like '1|*') 'The redirect was not to http.'
                Assert-That ((Get-WithCurl "huge $File" '--max-filesize 1000000') -like '63|*') 'The huge file was not huge.'
                Assert-Equal (Get-WithCurl 'huge release-manifest.json') "0|2|$Size" 'A fault of another file'
            }
            Invoke-Check 'the real download helper refuses a certificate that the PC does not trust' {
                Assert-Equal (Invoke-Program "$Programs\fast\keeper-0.1.1.exe" 'fetch manifest').Code 12175 'The exit code'
            }
        }
        if ($Only -contains 'Refusals') { Reset-Place; Test-Refusals }
        if ($Only -contains 'Rollbacks') { Reset-Place; Test-Rollbacks }
        if ($Only -contains 'Kills') { Reset-Place; Test-Kills; Test-StateProblems }
    }
} finally {
    Stop-UpdateServer
    if ($Outer -and -not $Outer.HasExited) { & $Place.Stop }
}
exit $Code
