# Runs the update server of the install test until it is ended. Serves this PC only, and changes
# nothing, so it runs anywhere. See server.cs.
param(
    [Parameter(Mandatory)][string]$Site,
    [Parameter(Mandatory)][string]$Pfx,
    [Parameter(Mandatory)][string]$LogFile
)
$ErrorActionPreference = 'Stop'
Add-Type -Path "$PSScriptRoot\server.cs"
[WrConnectTest.Server]::Run($Site, $Pfx, 47443, $LogFile)
