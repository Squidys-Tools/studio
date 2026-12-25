# Install Mesa's lavapipe, the software Vulkan driver that `--software` renders and the
# tests use, from MSYS2 (https://www.msys2.org), and register it with the Vulkan loader.
# Registers it for every user when run as administrator, which an elevated process needs,
# and otherwise for this user.
#
# The driver and the libraries it needs go in a folder of their own, which must come first
# on PATH: Windows looks for them there, and another MinGW's libstdc++ found earlier stops
# the driver loading ("Unable to find a Vulkan driver"). ucrt64\bin itself would do, but
# could also change which gcc a build uses.
param([string]$Msys = 'C:\msys64')
$ErrorActionPreference = 'Stop'

& "$Msys\usr\bin\pacman.exe" -Sy --noconfirm --needed mingw-w64-ucrt-x86_64-mesa
if ($LASTEXITCODE) { throw "pacman failed: $LASTEXITCODE" }

$bin = "$Msys\ucrt64\bin"
$dir = "$Msys\lavapipe"
New-Item $dir -ItemType Directory -Force | Out-Null
$path = $env:PATH
$env:PATH = "$bin;$Msys\usr\bin;$path"
$libraries = & "$Msys\usr\bin\ldd.exe" "$bin\vulkan_lvp.dll" |
    ForEach-Object { if ($_ -match '=> /ucrt64/bin/(\S+)') { $Matches[1] } } | Sort-Object -Unique
$env:PATH = $path
if (!$libraries) { throw 'ldd found none of the libraries the driver needs' }
foreach ($name in @('vulkan_lvp.dll') + $libraries) { Copy-Item "$bin\$name" $dir -Force }
# A graphics driver installs the loader; a machine without one uses MSYS2's.
if (!(Test-Path "$env:SystemRoot\System32\vulkan-1.dll")) { Copy-Item "$bin\vulkan-1.dll" $dir -Force }

$source = Get-ChildItem "$Msys\ucrt64\share\vulkan\icd.d\lvp_icd*.json" | Select-Object -First 1
if (!$source) { throw 'the mesa package has no lavapipe manifest' }
$json = Get-Content $source.FullName -Raw | ConvertFrom-Json
$json.ICD.library_path = '.\vulkan_lvp.dll'
$manifest = "$dir\lvp_icd.json"
[IO.File]::WriteAllText($manifest, ($json | ConvertTo-Json))

$me = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
$hive = if ($me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { 'HKLM' } else { 'HKCU' }
$key = "${hive}:\SOFTWARE\Khronos\Vulkan\Drivers"
if (!(Test-Path $key)) { New-Item $key -Force | Out-Null }
New-ItemProperty $key -Name $manifest -Value 0 -PropertyType DWord -Force | Out-Null
"registered $manifest in $key, with $($libraries -join ', ')"
"put $dir first on PATH to use it: `$env:PATH = `"$dir;`$env:PATH`""
