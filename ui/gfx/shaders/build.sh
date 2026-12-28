#!/bin/sh
# Compile the UI's shaders to spv/, which the binary embeds. Run it after editing a shader
# and commit the result; CI runs it and fails if spv/ changes. Needs glslangValidator, the
# version crates/stage/shaders/build.sh names.
set -eu
cd "$(dirname "$0")"
mkdir -p spv
for src in *.vert.hlsl *.frag.hlsl; do
    name=${src%.hlsl}
    glslangValidator -D -V --target-env vulkan1.3 -S "${name##*.}" -e main -I. -o "spv/$name.spv" "$src" >/dev/null || {
        glslangValidator -D -V --target-env vulkan1.3 -S "${name##*.}" -e main -I. "$src"
        exit 1
    }
    echo "$name"
done
