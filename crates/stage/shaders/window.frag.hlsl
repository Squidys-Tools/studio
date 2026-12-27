#include "scene_pixel.hlsli"
#include "twin.hlsli"

Texture2D uFrame : register(t0);
SamplerState frameSampler : register(s0);
static const float2 TWIN_PT = float2(1440.0, 900.0);

float4 main(PSIn input) : SV_Target0 {
    float subpixel = uParams.x;
    float glassSheen = uParams.y;
    float2 px = input.uv * TWIN_PX;
    float2 footprint2 = abs(ddx(px)) + abs(ddy(px));
    float2 sampleUv = snappedPx(px, footprint2) / TWIN_PX;
    float lodScale = exp2(-0.35);
    float3 colour = uFrame.SampleGrad(frameSampler, sampleUv, ddx(input.uv) * lodScale, ddy(input.uv) * lodScale).rgb;

    float pool = lightPool(input.worldPosition);
    colour = lightTwin(colour, px, footprint2, input, pool, subpixel, glassSheen);

    float2 pt = input.uv * TWIN_PT;
    float edgeDistance = min(min(pt.x, TWIN_PT.x - pt.x), min(pt.y, TWIN_PT.y - pt.y));
    float rim = 1.0 - smoothstep(0.0, 1.6, edgeDistance);
    colour += float3(0.012, 0.012, 0.012) * rim * pool;

    return float4(colour, lensDistance(input.worldPosition));
}
