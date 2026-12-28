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
// The graded colour of linear light at this pixel, before grain, fade and titles.
float3 grade(float3 light, float2 uv) {
    float3 c = light * uExposure;
    c = float3(filmic(c.r, uShoulder), filmic(c.g, uShoulder), filmic(c.b, uShoulder));
    float2 q = uv - 0.5;
    q.x *= uResolution.x / uResolution.y;
    float vign = smoothstep(0.5, 1.05, length(q) * 2.0);
    c *= 1.0 - uVignette * vign;
    return linearToSrgb(clamp(c, 0.0, 1.0));
}
float grain(PSIn input) {
    float2 gl = float2(input.position.x, uResolution.y - input.position.y);
    return (grainHash(gl, fmod(uFrame, 2048.0)) - 0.5) * uGrain * 0.5;
}
float4 main(PSIn input) : SV_Target0 {
    float4 lit = tDof.Sample(inputSampler, input.uv);
    float3 glow = tBloom.Sample(inputSampler, input.uv).rgb * uBloom;
    float4 title = tTitles.Sample(inputSampler, input.uv);
#ifndef MATTE
    float3 c = grade(lit.rgb + glow, input.uv) + grain(input);
    c *= 1.0 - uFade;
    c = c * (1.0 - title.a) + clamp(title.rgb, 0.0, 1.0);
    return float4(c, 1.0);
#else
    // A transparent render (final_matte.frag), in straight alpha. lit.rgb is light
    // premultiplied by the coverage lit.a. The solid part is graded as its own colour, and
    // the bloom that spills past it shows as much as it would over black.
    float cover = saturate(lit.a);
    float3 solid = cover > 0.0 ? saturate(grade(lit.rgb / cover + glow, input.uv) + grain(input)) : 0.0;
    float3 spill = grade(glow, input.uv);
    float alpha = cover + (1.0 - cover) * max(spill.r, max(spill.g, spill.b));
    float3 c = solid * cover + spill * (1.0 - cover);
    // Fading goes to nothing, not to black.
    c *= 1.0 - uFade;
    alpha *= 1.0 - uFade;
    c = c * (1.0 - title.a) + clamp(title.rgb, 0.0, 1.0);
    alpha = alpha * (1.0 - title.a) + title.a;
    // Players that ignore alpha show the colour as it is, so keep it from standing out where
    // there is next to none: a faint shadow's 8-bit colour divides back to a bright fringe.
    // Dividing by no less than FAINT moves what shows over a background by 2/255 at most.
    static const float FAINT = 8.0 / 255.0;
    float3 straight = c / max(alpha, FAINT);
    // Less than half a step of alpha rounds to none; keep those pixels clean.
    return alpha < 0.5 / 255.0 ? float4(0.0, 0.0, 0.0, 0.0) : float4(straight, alpha);
#endif
}
