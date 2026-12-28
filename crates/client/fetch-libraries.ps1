# Downloads what building on Windows needs into third_party\ in the repo: FFmpeg and SDL3 for the client,
# and Go for the guest program (guest\build.ps1).
# Changes nothing else, needs no administrator rights, and does nothing if they are already there.
# -WithoutGo leaves Go out: only a release and work on the guest program need it.
# On Ubuntu use fetch-libraries.sh.
#
# Each SHA-256 is the publisher's. FFmpeg's is in checksums.sha256 of its release, GitHub shows the one of
# the SDL3 file, and go.dev/dl shows Go's. To change a version, change its URL and SHA-256 here and run
# this again.
param([switch]$WithoutGo)
$ErrorActionPreference = 'Stop'
$ThirdParty = Join-Path (Resolve-Path "$PSScriptRoot\..\..").Path 'third_party'

# Always an "lgpl-shared" build of FFmpeg, never a "gpl" one.
# The programs and manuals of the libraries are not needed.
$NotNeeded = '*.exe', '*/doc', '*/arm64', '*/x86'
$Libraries = @(
    @{
        Name = 'ffmpeg'
        Url = 'https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-11-30-12-45/ffmpeg-n9.1-7-gb19b76de55-win64-lgpl-shared-9.1.zip'
        Exclude = $NotNeeded
        Sha256 = '6a8af335105d39a89a4314b03d913e5e2d37a54301ba3c88e9d4a02b04fdced7'
    }
    @{
        Name = 'sdl3'
        Url = 'https://github.com/libsdl-org/SDL/releases/download/release-3.4.22/SDL3-devel-3.4.22-VC.zip'
        Exclude = $NotNeeded
        Sha256 = '8e2abf2c6a0d91593b1cc9af6da5368f916da7fc8defae1bb1921247ba30954b'
    }
    @{
        Name = 'go'
        Url = 'https://go.dev/dl/go1.27.5.windows-amd64.zip'
        Exclude = @('go/test')
        Sha256 = 'd32fac0b088b92c35df5c230fd5e8a71f3b68c5196c5c53dd349cbcb989e1847'
    }
)

New-Item -ItemType Directory -Force $ThirdParty | Out-Null
foreach ($Library in $Libraries) {
    $Name = $Library.Name
    if ($WithoutGo -and $Name -eq 'go') { continue }
    $Folder = "$ThirdParty\$Name"
    # Written last, so a half-finished folder never counts as done.
    $Done = "$Folder\fetched-sha256.txt"
    if ((Test-Path $Done) -and (Get-Content $Done) -eq $Library.Sha256) {
        Write-Host "$Name is already there."
        continue
    }
    $Zip = "$ThirdParty\$Name.zip"
    Write-Host "Downloading $($Library.Url)"
    & "$env:SystemRoot\System32\curl.exe" --fail --location --silent --show-error --retry 3 --proto '=https' --proto-redir '=https' --output $Zip $Library.Url
    if ($LASTEXITCODE -ne 0) { throw "Could not download $Name. Check the internet connection and try again." }
    $Actual = (Get-FileHash -Algorithm SHA256 $Zip).Hash
    if ($Actual -ne $Library.Sha256) {
        Remove-Item $Zip
        throw "The download of $Name is not the expected file, so it was deleted. Its SHA-256 is $Actual, not $($Library.Sha256)."
    }
    if (Test-Path $Folder) { Remove-Item -Recurse -Force $Folder }
    New-Item -ItemType Directory $Folder | Out-Null
    $Exclude = $Library.Exclude | ForEach-Object { '--exclude', $_ }
    & "$env:SystemRoot\System32\tar.exe" -xf $Zip -C $Folder --strip-components 1 @Exclude
    if ($LASTEXITCODE -ne 0) { throw "Could not unpack $Name." }
    Remove-Item $Zip
    Set-Content -Encoding ascii $Done $Library.Sha256
    Write-Host "$Name is ready in $Folder"
}
