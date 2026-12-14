# Builds RedmineTime-<version>.msi and RedmineTime-<version>-windows-portable.zip in target\dist, for x64.
# Needs the WiX 6 .NET tool: dotnet tool install --global wix --version 6.0.2 (WiX 7 asks to accept the OSMF EULA).
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

Set-Location (Join-Path $PSScriptRoot '..')

$version = (Select-String -Path Cargo.toml -Pattern '^version = "([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$target = 'x86_64-pc-windows-msvc'
$dist = 'target\dist'

cargo build --release --locked --target $target
$exe = (Resolve-Path "target\$target\release\redmine-time.exe").Path

if (Test-Path $dist) { Remove-Item $dist -Recurse -Force }
New-Item -ItemType Directory $dist | Out-Null

# An MSI version takes numbers only, so a pre-release keeps its suffix in the file name alone.
$msiVersion = $version -replace '-.*$', ''
wix build packaging\windows\RedmineTime.wxs -arch x64 -d "Version=$msiVersion" -d "Exe=$exe" `
    -o "$dist\RedmineTime-$version.msi"

$portable = "$dist\portable"
New-Item -ItemType Directory $portable | Out-Null
Copy-Item $exe "$portable\RedmineTime.exe"
Compress-Archive -Path "$portable\*" -DestinationPath "$dist\RedmineTime-$version-windows-portable.zip"
Remove-Item $portable -Recurse

Get-ChildItem $dist -Name
