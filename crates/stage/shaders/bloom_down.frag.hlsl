#include "post.hlsli"
#include "blur9.hlsli"

Texture2D tInput : register(t0);
SamplerState inputSampler : register(s0);
cbuffer PostCB : register(b0) {
    float2 uTexel;
    float2 bloomPad;
};
float4 main(PSIn input) : SV_Target0 {
    return float4(blur9(tInput, inputSampler, input.uv, uTexel), 1.0);
}
