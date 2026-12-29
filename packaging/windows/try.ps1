# Installs the package on a build machine, runs two copies against each other and takes screenshots.
param([string]$Arch)
$ErrorActionPreference = "Stop"
$out = New-Item -ItemType Directory -Force try
$setup = (Get-ChildItem dist/pairova-*-setup.exe).FullName
# As if someone had cancelled Windows' firewall question before.
New-NetFirewallRule -DisplayName "pairova.exe" -Direction Inbound -Program "$env:LOCALAPPDATA\Programs\Pairova\pairova.exe" -Action Block | Out-Null
Start-Process $setup -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/TASKS=autostart,firewall" -Wait
$exe = "$env:LOCALAPPDATA\Programs\Pairova\pairova.exe"
if (-not (Test-Path $exe)) { throw "not installed" }

$b = "$env:RUNNER_TEMP\second"
New-Item -ItemType Directory -Force $b | Out-Null
Start-Process $exe -ArgumentList daemon
$env:PAIROVA_CONFIG = $b; $env:PAIROVA_PORT = "47222"
Start-Process $exe -ArgumentList daemon
Remove-Item Env:PAIROVA_CONFIG, Env:PAIROVA_PORT
Start-Sleep 3
if (-not (Get-NetFirewallRule -DisplayName Pairova -ErrorAction SilentlyContinue)) { throw "no firewall rule" }
if (Get-NetFirewallRule -DisplayName "pairova.exe" -ErrorAction SilentlyContinue) { throw "the old block rule is still there" }

python packaging/windows/try.py $exe $b $out.FullName
if ($LASTEXITCODE) { throw "the two copies could not talk to each other" }

& $exe quit | Out-Null
$env:PAIROVA_CONFIG = $b; & $exe quit | Out-Null; Remove-Item Env:PAIROVA_CONFIG
Start-Sleep 2
$un = (Get-ChildItem "$env:LOCALAPPDATA\Programs\Pairova\unins*.exe").FullName
Start-Process $un -ArgumentList "/VERYSILENT" -Wait
Start-Sleep 2
if (Test-Path "HKCU:\Software\Classes\*\shell\Pairova") { throw "the menu was left behind" }
$left = Get-NetFirewallApplicationFilter | Where-Object { $_.Program -like "*\Programs\Pairova\pairova.exe" }
if ($left) { $left | Get-NetFirewallRule | Format-Table DisplayName, Action | Out-String; throw "firewall rules were left behind" }
if (Get-Process pairova -ErrorAction SilentlyContinue) { throw "it is still running" }
"PASS removed cleanly"
