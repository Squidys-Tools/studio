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
    float4 world = mul(float4(input.position, 1.0), World);
    output.worldPosition = world.xyz;
    output.worldNormal = normalize(mul(float4(input.normal, 0.0), World).xyz);
    output.uv = input.uv;
    float4 view = mul(world, View);
    output.position = mul(view, Projection);
    return output;
}
