# Builds wr-connect-guest.exe and the licences of what is in it.
#
#   powershell -ExecutionPolicy Bypass -File guest\build.ps1 [-Offline] [-Test]
#
# Needs Go from crates\client\fetch-libraries.ps1. The first run downloads the modules, which go.sum checks;
# with -Offline a missing one is an error. -Test runs the tests first; no port is opened but on 127.0.0.1.
# Writes only below -Work and -Out. The same source gives the same file in every folder.
param(
    [string]$Go = "$PSScriptRoot\..\third_party\go",
    [string]$Work = "$PSScriptRoot\..\third_party\guest-work",
    [string]$Out = "$PSScriptRoot\..\third_party\guest",
    [switch]$Offline,
    [switch]$Test
)
$ErrorActionPreference = 'Stop'

# Parts of Tailscale that are left out, so that they cannot run and the program is smaller. Among them are
# sending logs (logtail), taking connections (peerapiserver), orders from Tailscale's servers (c2n) and
# updates. It is everything that tailscale.com/feature/featuretags lists for its MinTags, but for netstack,
# gro, nattraversal, portmapper, useproxy, bakedroots, health, ipnbus and tailnetlock.
$LeftOut = @'
ace acme advertiseexitnode advertiseroutes androidbin androiddns appconnectors aws bird c2n
cachenetmap captiveportal capture cliconndiag clientmetrics clientupdate cloud colorable completion
completion_scripts conn25 connreject dbus debug debugeventbus debugportmapper desktop_sessions dns
dnsresolvecache doctor drive exitnodehealth favorites flashappliance hujsonconf identityfederation
iptables kube linkspeed linuxdnsfight listenrawdisco logtail netlog networkmanager oauthkey osrouter
outboundproxy peerapiclient peerapiserver portlist posture qrcodes relayserver remoteconfig resolved
routecheck runtimemetrics sdnotify serve serviceclientprefs ssh synology syslog syspolicy systray
taildrop tap tpm tundevstats unixsocketidentity useexitnode usermetrics useroutes wakeonlan
webbrowser webclient
'@ -split '\s+' | ForEach-Object { "ts_omit_$_" }
$Tags = $LeftOut -join ','

foreach ($Folder in "$Work\tmp", "$Work\appdata", $Out) { New-Item -ItemType Directory -Force $Folder | Out-Null }
$Go = (Resolve-Path $Go).Path
$Work = (Resolve-Path $Work).Path
$Out = (Resolve-Path $Out).Path
$Program = "$Go\bin\go.exe"

$Settings = @{
    GOROOT = $Go; GOPATH = "$Work\path"; GOMODCACHE = "$Work\modules"; GOCACHE = "$Work\cache"; GOTMPDIR = "$Work\tmp"
    APPDATA = "$Work\appdata"; GOENV = 'off'; GOTOOLCHAIN = 'local'; GOWORK = 'off'; GOEXPERIMENT = ''
    GOFLAGS = '-mod=readonly -modcacherw'; GOOS = 'windows'; GOARCH = 'amd64'; GOAMD64 = 'v1'; CGO_ENABLED = '0'
    GOPROXY = $(if ($Offline) { 'off' } else { 'https://proxy.golang.org' }); GOMEMLIMIT = '1500MiB'
    GOSUMDB = 'sum.golang.org'; GONOSUMDB = ''; GOPRIVATE = ''; GOINSECURE = ''; GONOPROXY = ''
}
$Before = @{}
foreach ($Name in $Settings.Keys) {
    $Before[$Name] = [Environment]::GetEnvironmentVariable($Name)
    [Environment]::SetEnvironmentVariable($Name, $Settings[$Name])
}
Push-Location $PSScriptRoot
try {
    if ($Test) {
        & $Program test -count=1 -p 2 -tags $Tags .
        if ($LASTEXITCODE -ne 0) { throw 'A test failed.' }
    }
    & $Program build -p 2 -trimpath -buildvcs=false -ldflags '-s -w -buildid=' -tags $Tags -o "$Out\wr-connect-guest.exe" .
    if ($LASTEXITCODE -ne 0) { throw 'Could not build wr-connect-guest.exe.' }

    # Every package that is linked, with its module.
    $Packages = & $Program list -deps -tags $Tags -f '{{if .Module}}{{if .Module.Version}}{{.Module.Path}} {{.Module.Version}}|{{.Module.Dir}}|{{.Dir}}{{end}}{{end}}' .
    if ($LASTEXITCODE -ne 0) { throw 'Could not list the modules.' }
} finally {
    Pop-Location
    foreach ($Name in $Settings.Keys) { [Environment]::SetEnvironmentVariable($Name, $Before[$Name]) }
}

$Kinds = [ordered]@{
    'Apache-2.0' = 'Apache License\s+Version 2\.0'
    'MIT' = 'Permission is hereby granted, free of charge'
    'BSD' = 'Redistribution and use in source and binary forms'
    'ISC' = 'Permission to use, copy, modify, and(/or)? distribute this software'
}
# Each licence text once, with the modules that have it.
$Texts = [ordered]@{}
$Found = [ordered]@{}
function Add-License([string]$Module, [string]$File) {
    $Text = ([IO.File]::ReadAllText($File) -replace "`r`n", "`n").Trim()
    if (-not $Texts.Contains($Text)) { $Texts[$Text] = @() }
    if ($Texts[$Text] -notcontains $Module) { $Texts[$Text] += $Module }
    $Kind = @($Kinds.Keys | Where-Object { $Text -match $Kinds[$_] })
    if ((Split-Path $File -Leaf) -notlike 'NOTICE*') {
        if (-not $Kind) { throw "$Module has a licence that is not known here. Read it: $File" }
        $Found[$Module] = @($Found[$Module]) + $Kind | Where-Object { $_ } | Select-Object -Unique
    }
}
$Version = (Get-Content "$Go\VERSION" -TotalCount 1) -replace '^go', ''
Add-License "Go $Version (its standard library)" "$Go\LICENSE"
foreach ($Package in $Packages | Sort-Object -Unique) {
    $Module, $Top, $Folder = $Package -split '\|'
    # Also in the folders between: some modules have parts by others.
    while ($true) {
        Get-ChildItem -File $Folder | Sort-Object Name |
            Where-Object { $_.Name -match '^(LICEN[SC]E|COPYING|COPYRIGHT|NOTICE|UNLICENSE)([.-]|$)' -and $_.Extension -ne '.go' } |
            ForEach-Object { Add-License $Module $_.FullName }
        if ($Folder -eq $Top) { break }
        $Folder = Split-Path $Folder
    }
    if (-not $Found.Contains($Module)) { throw "$Module has no licence text." }
}
$Line = '=' * 80
$All = "Go modules in wr-connect-guest.exe`nEach is at https://pkg.go.dev under its name, with its source.`n`n"
foreach ($Module in $Found.Keys) { $All += "  ${Module}: $($Found[$Module] -join ', ')`n" }
foreach ($Text in $Texts.Keys) { $All += "`n`n$Line`n$($Texts[$Text] -join "`n")`n$Line`n`n$Text`n" }
[IO.File]::WriteAllText("$Out\licenses.txt", ($All -replace "`n", "`r`n"))
Write-Host "Built $Out\wr-connect-guest.exe"
