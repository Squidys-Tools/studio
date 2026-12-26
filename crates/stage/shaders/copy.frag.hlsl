#include "post.hlsli"

Texture2D tInput : register(t0);
SamplerState inputSampler : register(s0);
float4 main(PSIn input) : SV_Target0 {
    return float4(tInput.Sample(inputSampler, input.uv).rgb, 1.0);
}
