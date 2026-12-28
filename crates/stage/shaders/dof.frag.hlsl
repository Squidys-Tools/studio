#include "post.hlsli"
#include "lens.hlsli"

Texture2D tScene : register(t0);
// With MATTE (dof_matte.frag), also blur the coverage in tMatte's alpha into the output's
// alpha, for a transparent render.
#ifdef MATTE
Texture2D tMatte : register(t1);
#endif
SamplerState inputSampler : register(s0);
// The tap count, set when the pipeline is made; the buffer always has room for the most.
[[vk::constant_id(0)]] const int TAPS = 256;
cbuffer TapCB : register(b1) {
    float4 uTaps[256];
};
float4 main(PSIn input) : SV_Target0 {
    float4 center = tScene.Sample(inputSampler, input.uv);
    float centerCoc = cocPx(center.a);
    float radius = max(abs(centerCoc), 1.0);
#ifdef MATTE
    // Coverage is averaged over what the taps reach, so a solid area stays exactly solid.
    float solid = tMatte.SampleLevel(inputSampler, input.uv, 0.0).a;
    float reached = 1.0;
#endif
    if (radius <= 1.5) {
#ifdef MATTE
        return float4(center.rgb, solid);
#else
        return float4(center.rgb, 1.0);
#endif
    }
    float2 gl = float2(input.position.x, (1.0 / uTexel.y) - input.position.y);
    float3 hj = frac(float3(gl.x * 0.1031, gl.y * 0.103, 0.0973));
    hj += dot(hj, hj.yzx + 33.33);
    float jitter = frac((hj.x + hj.y) * hj.z) * 6.2831853;
    float cj = cos(jitter);
    float sj = sin(jitter);
    float3 acc = center.rgb;
    float norm = 1.0;
    // SampleLevel, not Sample: a loop with an early return above it has no gradients.
    [loop]
    for (int i = 0; i < TAPS; i++) {
        float4 tap = uTaps[i];
        float2 rt = float2(tap.x * cj - tap.y * sj, tap.x * sj + tap.y * cj);
        float dist = tap.z * radius;
        // The spiral is in GL space (y up); uv runs down.
        float2 offset = float2(rt.x, -rt.y) * radius * uTexel;
        float4 s = tScene.SampleLevel(inputSampler, input.uv + offset, 0.0);
        float tapCoc = cocPx(s.a);
        float cover = clamp((abs(tapCoc) - dist) / 1.5, 0.0, 1.0);
        acc += s.rgb * cover;
        norm += clamp((radius - dist) / 1.5, 0.0, 1.0);
#ifdef MATTE
        solid += tMatte.SampleLevel(inputSampler, input.uv + offset, 0.0).a * cover;
        reached += cover;
#endif
    }
#ifdef MATTE
    return float4(acc / norm, solid / reached);
#else
    return float4(acc / norm, 1.0);
#endif
}
