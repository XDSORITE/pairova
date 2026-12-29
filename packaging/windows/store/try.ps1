# Installs the Store package on a build machine and runs it against a normal copy.
# Registering the unpacked folder in developer mode needs no signature.
$ErrorActionPreference = "Stop"
$out = New-Item -ItemType Directory -Force try
reg add HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock /t REG_DWORD /f /v AllowDevelopmentWithoutDevLicense /d 1 | Out-Null
Import-Module Appx -UseWindowsPowerShell -WarningAction SilentlyContinue
Add-AppxPackage -Register "$PWD\dist\store\AppxManifest.xml"
$p = Get-AppxPackage | Where-Object InstallLocation -eq "$PWD\dist\store"
if (-not $p) { throw "not installed" }
"Installed $($p.PackageFullName)"
$data = "$env:LOCALAPPDATA\Packages\$($p.PackageFamilyName)"

# Windows gives these rules random names, so look for the program they are for.
function Rules { @(Get-NetFirewallRule -PolicyStore ActiveStore -DisplayName Pairova -ErrorAction SilentlyContinue | Where-Object { ($_ | Get-NetFirewallApplicationFilter).Program -like "*\dist\store\pairova.exe" }) }
$rules = Rules
$rules | Format-Table Name, DisplayName, Profile, Direction, Action | Out-String
if ($rules.Count -lt 2) { throw "the firewall rules are missing" }

$b = "$env:RUNNER_TEMP\third"
New-Item -ItemType Directory -Force $b | Out-Null
# Without a rule for the normal copy, Windows asks about that one.
New-NetFirewallRule -DisplayName "Pairova second copy" -Direction Inbound -Program "$PWD\target\release\pairova.exe" -Action Allow | Out-Null
$exe = "$env:LOCALAPPDATA\Microsoft\WindowsApps\pairova.exe"
Start-Process $exe -ArgumentList daemon
$env:PAIROVA_CONFIG = $b; $env:PAIROVA_PORT = "47222"
Start-Process target\release\pairova.exe -ArgumentList daemon
Remove-Item Env:PAIROVA_CONFIG, Env:PAIROVA_PORT
Start-Sleep 3

$env:STORE_APP = "$($p.PackageFamilyName)!Pairova"
pip install --quiet --disable-pip-version-check comtypes
python packaging/windows/try.py $exe $b $out.FullName --store
$failed = $LASTEXITCODE
"Firewall rules that Windows made by itself, for programs it asked about:"
$asked = Get-NetFirewallRule | Where-Object { $_.Action -eq "Block" -and $_.DisplayName -like "*pairova*" }
$asked | ForEach-Object { "$($_.DisplayName) $(($_ | Get-NetFirewallApplicationFilter).Program)" }
if ($asked) { throw "Windows asked about the firewall" }
Get-ChildItem "$data\LocalState" | Format-Table Name, Length | Out-String
if ($failed) { throw "the Store version did not work" }

# Loading a file from the package's own data folder is what a Store app might not be allowed to do.
$d = Start-Process $exe -ArgumentList decoder, install -Wait -PassThru
Get-ChildItem "$data\LocalState\decoder" | Format-Table Name, Length | Out-String
if ($d.ExitCode -or -not (Test-Path "$data\LocalState\decoder\openh264-*.dll")) { throw "the video decoder does not work in the Store version" }
"PASS video decoder downloaded and loaded"

& $exe quit | Out-Null
$env:PAIROVA_CONFIG = $b; & target\release\pairova.exe quit | Out-Null; Remove-Item Env:PAIROVA_CONFIG
Start-Sleep 2

# Windows only allows start at sign-in after the app was opened from the Start menu once.
Start-Process "shell:AppsFolder\$($p.PackageFamilyName)!Pairova"
Start-Sleep 5
Get-Process pairova | Where-Object MainWindowTitle | ForEach-Object { $_.CloseMainWindow() | Out-Null }
& $exe quit | Out-Null
Start-Sleep 2
$state = (Get-ItemProperty "HKCU:\Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\SystemAppData\$($p.PackageFamilyName)\Pairova").State
if ($state -ne 2) { throw "start at sign-in is not on: $state" }
"PASS Windows has start at sign-in switched on"
if (Get-Process pairova -ErrorAction SilentlyContinue) { throw "it did not quit" }

Remove-AppxPackage $p.PackageFullName
Start-Sleep 2
if (Test-Path "$data\LocalState") { throw "settings were left behind" }
if (Rules) { throw "a firewall rule was left behind" }
"PASS removed cleanly"
