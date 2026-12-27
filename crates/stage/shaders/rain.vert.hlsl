// Raindrops and splashes, whose quads are built in world space by src/rain.rs. The normal
// carries the sprite's opacity and kind.
#include "scene.hlsli"

struct VSIn {
    float3 position : POSITION;
    float3 normal : NORMAL;
    float2 uv : TEXCOORD0;
};
struct VSOut {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
    float3 worldPosition : TEXCOORD1;
    float3 worldNormal : TEXCOORD2;
};
VSOut main(VSIn input) {
    VSOut output;
    output.worldPosition = input.position;
    output.worldNormal = input.normal;
    output.uv = input.uv;
    float4 view = mul(float4(input.position, 1.0), View);
    output.position = mul(view, Projection);
    return output;
}
