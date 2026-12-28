# Build the UI to target\release\studio-ui.exe, beside the studio it starts, with SDL3.dll.
# Needs `odin` on PATH (or -Odin <path>) and a MinGW-w64 gcc; README.md says which versions.
#
# Odin links with Microsoft's linker, so it stops at an object file here and gcc links that.
param([string]$Odin = 'odin', [string]$Gcc = 'gcc')
$ErrorActionPreference = 'Stop'

function Run([string]$Program, [string[]]$Arguments) {
    & $Program $Arguments
    if ($LASTEXITCODE) { throw "$Program failed: $LASTEXITCODE" }
}

$release = Join-Path $PSScriptRoot '../target/release'
$work = Join-Path $release 'studio-ui-build'
New-Item $work -ItemType Directory -Force | Out-Null
$vendor = Join-Path "$(Run $Odin 'root')" 'vendor'

# Odin comes with the source of the stb libraries, and with MSVC builds of them.
$objects = foreach ($name in 'stb_truetype', 'stb_image', 'stb_image_write') {
    Run $Gcc '-O2', '-c', "$vendor/stb/src/$name.c", '-o', "$work/$name.o"
    "$work/$name.o"
}
Run $Odin 'build', $PSScriptRoot, '-target:windows_amd64', '-build-mode:obj', '-use-single-module', "-out:$work/studio-ui.obj", '-o:speed', '-vet', '-strict-style'

# Odin checks the stack under Microsoft's name for the routine that does it.
$libraries = 'ntdll', 'synchronization', 'bcrypt', 'ole32', 'user32', 'shell32', 'advapi32', 'userenv' |
    ForEach-Object { "-l$_" }
$dll = "$vendor/sdl3/SDL3.dll"
Run $Gcc (@('-municode', '-Wl,--defsym,__chkstk=___chkstk_ms', "$work/studio-ui.obj") + $objects + $dll + $libraries + @('-o', "$release/studio-ui.exe"))
Copy-Item $dll $release -Force
"built $release/studio-ui.exe"
