#include "post.hlsli"
#include "lens.hlsli"

Texture2D tScene : register(t0);
SamplerState inputSampler : register(s0);
float4 main(PSIn input) : SV_Target0 {
    float px = cocPx(tScene.Sample(inputSampler, input.uv).a);
    float n = px / uMaxCocPx;
    return float4(n, abs(n), 0.0, 1.0);
}
