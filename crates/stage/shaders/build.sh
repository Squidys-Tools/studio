#!/bin/sh
# Compile every shader to spv/, which the stage embeds. Run it after editing a shader and
# commit the result; CI runs it and fails if spv/ changes. Needs glslangValidator (Ubuntu
# 24.04's glslang-tools, the version CI uses).
#
# HLSL registers become bindings of descriptor set 0: b<n> is n, t<n> is 10 + n, s<n> is
# 20 + n. src/stage.rs lays the set out the same way.
set -eu
cd "$(dirname "$0")"
mkdir -p spv
for src in *.vert.hlsl *.frag.hlsl; do
    name=${src%.hlsl}
    glslangValidator -D -V --target-env vulkan1.3 -S "${name##*.}" -e main -I. \
        --hlsl-offsets --shift-texture-binding 10 --shift-sampler-binding 20 \
        -o "spv/$name.spv" "$src" >/dev/null || { glslangValidator -D -V -S "${name##*.}" -e main -I. "$src"; exit 1; }
    echo "$name"
done
