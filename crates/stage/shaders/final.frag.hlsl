#include "post.hlsli"

Texture2D tDof : register(t0);
Texture2D tBloom : register(t1);
Texture2D tTitles : register(t2);
SamplerState inputSampler : register(s0);
cbuffer PostCB : register(b0) {
    float2 uResolution;
    float uExposure;
    float uBloom;
    float uShoulder;
    float uVignette;
    float uGrain;
    float uFade;
    float uFrame;
    float3 finalPad;
};
float filmic(float x, float k) {
    return x <= 0.0 ? 0.0 : (x * (1.0 + k)) / (1.0 + k * x);
}
float3 linearToSrgb(float3 c) {
    return lerp(c * 12.92, 1.055 * pow(c, 1.0 / 2.4) - 0.055, step(0.0031308, c));
}
float grainHash(float2 xy, float frame) {
    float3 p = frac(float3(xy.x * 0.1031, xy.y * 0.103, frame * 0.0973));
    p += dot(p, p.yzx + 33.33);
    return frac((p.x + p.y) * p.z);
}
float4 main(PSIn input) : SV_Target0 {
    float3 c = (tDof.Sample(inputSampler, input.uv).rgb + tBloom.Sample(inputSampler, input.uv).rgb * uBloom) * uExposure;
    c = float3(filmic(c.r, uShoulder), filmic(c.g, uShoulder), filmic(c.b, uShoulder));
    float2 q = input.uv - 0.5;
    q.x *= uResolution.x / uResolution.y;
    float vign = smoothstep(0.5, 1.05, length(q) * 2.0);
    c *= 1.0 - uVignette * vign;
    c = linearToSrgb(clamp(c, 0.0, 1.0));
    float2 gl = float2(input.position.x, uResolution.y - input.position.y);
    c += (grainHash(gl, fmod(uFrame, 2048.0)) - 0.5) * uGrain * 0.5;
    c *= 1.0 - uFade;
    float4 title = tTitles.Sample(inputSampler, input.uv);
    c = c * (1.0 - title.a) + clamp(title.rgb, 0.0, 1.0);
    return float4(c, 1.0);
}
