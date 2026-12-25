# The screen proof through the host's own words, with and without WR-Connect installed. What it
# finds on the screens means nothing here, because a runner has no real monitor or sign-in.
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\guard.ps1"
. "$PSScriptRoot\machine.ps1"

$HostExe = "$Programs\fast\host-0.1.0.exe"
$ProofFolder = "$env:ProgramFiles\WR-Connect Proof"
$ProofData = "$env:ProgramData\WR-Connect Proof"
function Get-ProofService { Get-CimInstance Win32_Service -Filter "Name = 'WR-Connect-Proof'" }

function Invoke-Proof([string]$Word, [string]$Typed, [int]$Code, [string[]]$Parts) {
    $Done = Invoke-Program $HostExe $Word $Typed
    Assert-Equal $Done.Code $Code 'The exit code'
    foreach ($Part in $Parts) { Assert-That $Done.Text.Contains($Part) "It does not say: $Part" }
}

function Assert-ProofGone {
    Assert-That (-not (Get-ProofService)) 'The service of the proof is still there.'
    Assert-That (-not (Test-Path $ProofFolder)) 'The program of the proof is still there.'
    Assert-Equal @(Get-Process | Where-Object Name -like 'wr-connect-proof*').Count 0 'The number of programs left'
}

$Code = Invoke-Checks 'Screen proof' {
    Invoke-Check 'nothing to report or remove at first' {
        Invoke-Proof 'proof-report' '' 1 'is not installed, and there are no results'
        Invoke-Proof 'proof-remove' '' 0 'is not installed'
        Assert-That (-not (Test-Path $ProgramFolder)) 'The WR-Connect folder was left behind.'
    }
    Invoke-Check 'saying no starts nothing' {
        Invoke-Proof 'proof' "n`r`n" 1 'The screen proof was not started.'
        Assert-ProofGone
    }
    Invoke-Check 'install without WR-Connect' {
        Invoke-Proof 'proof' "y`r`n" 0 'The screen proof has started.', 'TAKE A PHOTO'
        Assert-Equal (Get-ProofService).State 'Running' 'State'
        Assert-That (-not (Test-Path $ProgramFolder)) 'The WR-Connect folder was left behind.'
    }
    Invoke-Check 'status: asking again shows the steps that are left' {
        # Its test of the normal desktop takes about 40 seconds.
        Start-Sleep 50
        Invoke-Proof 'proof' '' 0 'already installed', 'Steps left', 'Login screen after a restart'
    }
    Invoke-Check 'report, copied to the desktop without pictures' {
        Invoke-Proof 'proof-report' "y`r`n" 0 'Copied to '
        $Copy = Get-ChildItem ([Environment]::GetFolderPath('Desktop')) -Filter 'WR-Connect proof results*' | Select-Object -First 1
        $Names = @(Get-ChildItem $Copy.FullName).Name
        Assert-That ($Names -contains 'report.txt' -and -not ($Names | Where-Object { $_ -notin 'report.txt', 'log.txt' })) "Copied: $Names"
        Copy-Item -Recurse $Copy.FullName "$Out\proof-results"
    }
    Invoke-Check 'remove without WR-Connect: only the results stay' {
        Invoke-Proof 'proof-remove' '' 0 'Removed'
        Assert-ProofGone
        Assert-That (Test-Path $ProofData) 'The results are gone.'
        Assert-That (-not (Test-Path $ProgramFolder)) 'The WR-Connect folder was left behind.'
    }

    Initialize-Install
    Invoke-Check 'install, report and remove do not disturb WR-Connect' {
        $Keeper, $Running = (& $Place.Keeper).Id, (Wait-Running '0.1.0' 5).Id
        Invoke-Proof 'proof' "y`r`n" 0 'The screen proof has started.'
        Invoke-Proof 'proof' '' 0 'already installed'
        Invoke-Proof 'proof-report' "n`r`n" 0 'Steps left'
        Invoke-Proof 'proof-remove' '' 0 'Removed'
        Assert-ProofGone
        Assert-Equal (& $Place.Keeper).Id $Keeper 'The process number of the keeper'
        Assert-Equal (Wait-Running '0.1.0' 5).Id $Running 'The process number of the host'
        Assert-That (-not (Test-Path "$ProgramFolder\proof")) 'The copy of the proof is still there.'
        Assert-Service
        Assert-Permissions $ProgramFolder $true
    }
    Invoke-Check 'uninstalling WR-Connect leaves a running proof alone, and says so' {
        Invoke-Proof 'proof' "y`r`n" 0 'The screen proof has started.'
        $Done = Uninstall-Host
        Assert-That $Done.Text.Contains('the screen proof, which is still installed') 'It does not say that the proof stays.'
        Assert-Equal (Get-ProofService).State 'Running' 'State'
        Assert-That (-not (Test-Path $ProgramFolder)) 'The WR-Connect folder is still there.'
    }
    Invoke-Check 'remove the proof afterwards' {
        Invoke-Proof 'proof-remove' '' 0 'Removed'
        Assert-ProofGone
        Assert-That (-not (Test-Path $ProgramFolder)) 'The WR-Connect folder was left behind.'
    }
}
exit $Code
