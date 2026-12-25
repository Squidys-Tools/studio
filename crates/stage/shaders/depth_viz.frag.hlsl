#include "post.hlsli"

Texture2D tScene : register(t0);
SamplerState inputSampler : register(s0);
cbuffer PostCB : register(b0) {
    float uFocus;
    float3 depthPad;
};
float4 main(PSIn input) : SV_Target0 {
    float d = tScene.Sample(inputSampler, input.uv).a;
    float v = 1.0 - clamp(d / (2.0 * uFocus), 0.0, 1.0);
    return float4(v, v, v, 1.0);
}
