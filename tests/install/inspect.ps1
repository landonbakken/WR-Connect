# Waits for a download helper and writes what rights it, the keeper and the host have. With -Now it
# waits for nothing and writes about all that run. Only reads.
# machine.ps1 runs it as SYSTEM, because an administrator may not look at every token.
param([Parameter(Mandatory)][string]$OutFile, [int]$Seconds = 60, [switch]$Now)
$ErrorActionPreference = 'Stop'
$Lines = @()
try {
    Add-Type -Path "$PSScriptRoot\native.cs"
    $End = (Get-Date).AddSeconds($Seconds)
    while (-not $Lines) {
        $All = @(Get-CimInstance Win32_Process -Filter "Name LIKE 'wr-connect-%'")
        $Keepers = @($All | Where-Object Name -eq 'wr-connect-keeper.exe')
        $Helper = $Keepers | Where-Object { $Keepers.ProcessId -contains $_.ParentProcessId } | Select-Object -First 1
        $Problem = 'none was seen'
        if ($Helper -or ($Now -and $All)) {
            try {
                $Lines = @(foreach ($One in $All) {
                    $Role = if ($Helper -and $One.ProcessId -eq $Helper.ProcessId) { 'helper' } elseif ($One.Name -like '*keeper*') { 'keeper' } else { 'host' }
                    "$Role`: $([WrConnectTest.Native]::DescribeProcess($One.ProcessId)), session $($One.SessionId), command $($One.CommandLine)"
                })
            } catch {
                # A helper for one of the small files is gone at once, so look for the next one.
                $Lines = @()
                $Problem = "$_"
            }
        }
        if (-not $Lines -and (Get-Date) -gt $End) { throw "No download helper could be looked at: $Problem" }
        Start-Sleep -Milliseconds 100
    }
} catch {
    $Lines += "failed: $_"
}
# Renamed, so that nobody reads half of it.
$Lines | Set-Content -Encoding UTF8 "$OutFile.new"
Move-Item -Force "$OutFile.new" $OutFile
