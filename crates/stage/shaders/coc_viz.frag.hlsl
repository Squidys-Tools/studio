#include "post.hlsli"

Texture2D tCoc : register(t0);
SamplerState inputSampler : register(s0);
float4 main(PSIn input) : SV_Target0 {
    float c = tCoc.Sample(inputSampler, input.uv).r;
    float a = clamp(abs(c), 0.0, 1.0);
    float3 navy = float3(0.03, 0.04, 0.14);
    float3 purple = float3(0.42, 0.10, 0.66);
    float3 pink = float3(0.98, 0.23, 0.55);
    float3 hue = lerp(purple, pink, smoothstep(0.35, 1.0, a));
    return float4(lerp(navy, hue, pow(a, 0.55)), 1.0);
}
