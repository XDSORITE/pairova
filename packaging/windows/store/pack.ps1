# Makes the Microsoft Store package. Run after `cargo build --release -p pairova -p pairova-explorer`.
# The Store signs it, so the file is unsigned and only good for uploading to Partner Center.
# Partner Center > Product identity gives the three names; the defaults are for testing.
param([string]$Arch, [string]$Name, [string]$Publisher, [string]$PublisherName)
$ErrorActionPreference = "Stop"
if (-not $Name) { $Name = "XDSORITE.Pairova" }
if (-not $Publisher) { $Publisher = "CN=Pairova-Test" }
if (-not $PublisherName) { $PublisherName = "XDSORITE" }
$v = (Select-String -Path Cargo.toml -Pattern '^version = "(\d+)\.(\d+)\.(\d+)').Matches[0].Groups
# The Store wants a first number above 0 and a last number of 0, so 0.1.0 becomes 1.1.0.0.
$version = "$([int]$v[1].Value + 1).$($v[2].Value).$($v[3].Value).0"
$bin = (Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\makeappx.exe" | Sort-Object { [version]$_.Directory.Parent.Name } | Select-Object -Last 1).DirectoryName

$dir = "dist\store"
if (Test-Path $dir) { Remove-Item -Recurse $dir }
New-Item -ItemType Directory $dir | Out-Null
Copy-Item target\release\pairova.exe, target\release\pairova_explorer.dll, LICENSE, NOTICE $dir
Copy-Item -Recurse packaging\windows\store\Assets $dir
$esc = { param($s) [Security.SecurityElement]::Escape($s) }
$xml = [IO.File]::ReadAllText("$PWD\packaging\windows\store\AppxManifest.xml")
$xml = $xml.Replace("@NAME@", (& $esc $Name)).Replace("@PUBLISHER@", (& $esc $Publisher)).Replace("@PUBLISHER_NAME@", (& $esc $PublisherName)).Replace("@VERSION@", $version).Replace("@ARCH@", $Arch)
[IO.File]::WriteAllText("$PWD\$dir\AppxManifest.xml", $xml)

& "$bin\makepri.exe" createconfig /cf dist\pri.xml /dq en-US /o | Out-Null
if ($LASTEXITCODE) { throw "makepri createconfig failed" }
# By default the larger icons go to separate files that only work in a bundle.
$pri = [xml](Get-Content dist\pri.xml -Raw)
$pri.resources.packaging | ForEach-Object { $pri.resources.RemoveChild($_) | Out-Null }
$pri.Save("$PWD\dist\pri.xml")
& "$bin\makepri.exe" new /pr $dir /cf dist\pri.xml /mn "$dir\AppxManifest.xml" /of "$dir\resources.pri" /o
if ($LASTEXITCODE) { throw "makepri failed" }
if (Test-Path "$dir\resources.*.pri") { throw "the icons were split" }
& "$bin\makeappx.exe" pack /o /d $dir /p "dist\store-$Arch.msix"
if ($LASTEXITCODE) { throw "makeappx failed" }
