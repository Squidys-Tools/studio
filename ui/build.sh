#!/bin/sh
# Build the UI to target/release/studio-ui, beside the studio it starts. Needs `odin` on PATH
# (or ODIN=<path>) and SDL3 installed; README.md says which versions.
set -eu
cd "$(dirname "$0")"
odin=${ODIN:-odin}

# Odin comes with the source of the stb libraries, and builds them once.
stb=$("$odin" root)vendor/stb
[ -f "$stb/lib/stb_image.a" ] && [ -f "$stb/lib/stb_truetype.a" ] || sh "$stb/src/build_stb.sh"

mkdir -p ../target/release
"$odin" build . -out:../target/release/studio-ui -o:speed -vet -strict-style "$@"
