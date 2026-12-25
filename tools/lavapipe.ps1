# Install Mesa's lavapipe, the software Vulkan driver that `--software` renders and the
# tests use, from MSYS2 (https://www.msys2.org), and register it with the Vulkan loader.
# Registers it for every user when run as administrator, which an elevated process needs,
# and otherwise for this user.
param([string]$Msys = 'C:\msys64')
$ErrorActionPreference = 'Stop'

& "$Msys\usr\bin\pacman.exe" -Sy --noconfirm --needed mingw-w64-ucrt-x86_64-mesa
if ($LASTEXITCODE) { throw "pacman failed: $LASTEXITCODE" }
$manifest = Get-ChildItem "$Msys\ucrt64\share\vulkan\icd.d\lvp_icd*.json" | Select-Object -First 1
if (!$manifest) { throw 'the mesa package has no lavapipe manifest' }

$me = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
$hive = if ($me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { 'HKLM' } else { 'HKCU' }
$key = "${hive}:\SOFTWARE\Khronos\Vulkan\Drivers"
if (!(Test-Path $key)) { New-Item $key -Force | Out-Null }
New-ItemProperty $key -Name $manifest.FullName -Value 0 -PropertyType DWord -Force | Out-Null
"registered $($manifest.FullName) in $key"

# A graphics driver installs the loader; a machine without one uses MSYS2's.
if (!(Test-Path "$env:SystemRoot\System32\vulkan-1.dll")) {
    "no Vulkan loader in System32: add $Msys\ucrt64\bin to the end of PATH"
}
