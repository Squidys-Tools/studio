#include "scene_pixel.hlsli"

Texture2D uFrame : register(t0);
SamplerState frameSampler : register(s0);
static const float2 TWIN_PX = float2(2880.0, 1800.0);
static const float2 TWIN_PT = float2(1440.0, 900.0);

float3 subpixelMask(float2 fraction, float2 footprint) {
    float aaRows = max(0.5 * footprint.y, 1e-4);
    float litRows = smoothstep(0.07 - aaRows, 0.07 + aaRows, fraction.y)
        * (1.0 - smoothstep(0.93 - aaRows, 0.93 + aaRows, fraction.y));
    float stripe = floor(fraction.x * 3.0);
    float lx = fraction.x * 3.0 - stripe;
    float aa = max(0.5 * footprint.x * 3.0, 1e-4);
    float lit = smoothstep(0.055 - aa, 0.055 + aa, lx)
        * (1.0 - smoothstep(1.0 - 0.055 - aa, 1.0 - 0.055 + aa, lx));
    lit *= litRows;
    float3 channel = stripe < 1.0 ? float3(1.0, 0.0, 0.0) : stripe < 2.0 ? float3(0.0, 1.0, 0.0) : float3(0.0, 0.0, 1.0);
    return channel * lit * 3.3783784 + float3(0.06, 0.06, 0.06);
}

float4 main(PSIn input) : SV_Target0 {
    float subpixel = uParams.x;
    float glassSheen = uParams.y;
    float2 px = input.uv * TWIN_PX;
    float2 cell = floor(px) + 0.5;
    float2 fraction = px - floor(px);
    float2 footprint2 = abs(ddx(px)) + abs(ddy(px));
    float footprint = max(footprint2.x, footprint2.y);

    float2 snap = float2(1.0, 1.0) - smoothstep(float2(0.5, 0.5), float2(1.0, 1.0), footprint2);
    float2 sampleUv = lerp(input.uv, cell / TWIN_PX, snap);
    float lodScale = exp2(-0.35);
    float3 colour = uFrame.SampleGrad(frameSampler, sampleUv, ddx(input.uv) * lodScale, ddy(input.uv) * lodScale).rgb;

    float fac = (1.0 - smoothstep(0.1, 0.3, footprint)) * subpixel;
    float3 mask = subpixelMask(fraction, footprint2);
    colour = lerp(colour, colour * mask, fac);

    float pool = lightPool(input.worldPosition);
    colour *= pool;

    float3 n = normalize(input.worldNormal);
    float3 v = normalize(uLensPosition - input.worldPosition);
    float fresnel = pow(clamp(1.0 - dot(n, v), 0.0, 1.0), 4.0);
    colour += float3(glassSheen, glassSheen, glassSheen) * fresnel * pool;

    float2 pt = input.uv * TWIN_PT;
    float edgeDistance = min(min(pt.x, TWIN_PT.x - pt.x), min(pt.y, TWIN_PT.y - pt.y));
    float rim = 1.0 - smoothstep(0.0, 1.6, edgeDistance);
    colour += float3(0.012, 0.012, 0.012) * rim * pool;

    return float4(colour, lensDistance(input.worldPosition));
}
