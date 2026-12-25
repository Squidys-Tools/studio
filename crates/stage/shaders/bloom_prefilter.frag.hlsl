#include "post.hlsli"

Texture2D tDof : register(t0);
SamplerState inputSampler : register(s0);
cbuffer PostCB : register(b0) {
    float2 uTexel;
    float uThreshold;
    float uKnee;
};
float scaleOf(float x) {
    float soft = clamp(x - uThreshold + uKnee, 0.0, 2.0 * uKnee);
    float quadratic = soft * soft / (4.0 * uKnee);
    return max(quadratic, x - uThreshold) / max(x, 1e-4);
}
float4 main(PSIn input) : SV_Target0 {
    float3 c = float3(0.0, 0.0, 0.0);
    c += tDof.Sample(inputSampler, input.uv + uTexel * float2(-0.5, -0.5)).rgb;
    c += tDof.Sample(inputSampler, input.uv + uTexel * float2(0.5, -0.5)).rgb;
    c += tDof.Sample(inputSampler, input.uv + uTexel * float2(-0.5, 0.5)).rgb;
    c += tDof.Sample(inputSampler, input.uv + uTexel * float2(0.5, 0.5)).rgb;
    c *= 0.25;
    float3 scale = float3(scaleOf(c.r), scaleOf(c.g), scaleOf(c.b));
    return float4(c * scale, 1.0);
}
