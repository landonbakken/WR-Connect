# Stops the script that loads it unless this PC is a throwaway one made by GitHub for one job.
# Those scripts install a service, trust a test certificate and add a user account, which must
# never happen on a real PC. Every sign must be there: most cannot be set by mistake.
$ErrorActionPreference = 'Stop'

function Get-RunnerSigns {
    $System = Get-CimInstance Win32_OperatingSystem
    $Computer = Get-CimInstance Win32_ComputerSystem
    [ordered]@{
        'GITHUB_ACTIONS is true'                = $env:GITHUB_ACTIONS -eq 'true'
        'RUNNER_ENVIRONMENT is github-hosted'   = $env:RUNNER_ENVIRONMENT -eq 'github-hosted'
        'ImageOS names a Windows runner image'  = $env:ImageOS -like 'win*'
        'the user is runneradmin'               = [Environment]::UserName -eq 'runneradmin'
        'Windows is a Server edition'           = $System.ProductType -eq 3
        'the PC is a Microsoft virtual machine' = $Computer.Manufacturer -eq 'Microsoft Corporation' -and $Computer.Model -eq 'Virtual Machine'
        'the runner tool folder exists'         = Test-Path 'C:\hostedtoolcache\windows'
    }
}

function Assert-DisposableRunner {
    $Missing = @((Get-RunnerSigns).GetEnumerator() | Where-Object { $_.Value -ne $true } | ForEach-Object { $_.Key })
    if ($Missing.Count) {
        throw "Refused: this is not a disposable GitHub-hosted runner. Not true: $($Missing -join '; ')."
    }
}

Assert-DisposableRunner
