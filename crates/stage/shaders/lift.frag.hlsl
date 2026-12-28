// An element of the copy raised off the window: a crop of the twin on its own quad.
// Drawn twice: its colour over what is behind, then its lens distance where it is solid.
#include "scene_pixel.hlsli"
#include "twin.hlsli"

// Premultiplied, sRGB-encoded.
Texture2D uFrame : register(t0);
SamplerState frameSampler : register(s0);

// uColor: the crop's origin and size in twin pixels. uParams: subpixel, glass sheen, and
// 1 in the distance pass.
float4 main(PSIn input) : SV_Target0 {
    float2 px = uColor.xy + input.uv * uColor.zw;
    float2 footprint2 = abs(ddx(px)) + abs(ddy(px));
    float2 sampleUv = (snappedPx(px, footprint2) - uColor.xy) / uColor.zw;
    float lodScale = exp2(-0.35);
    float4 texel = uFrame.SampleGrad(frameSampler, sampleUv, ddx(input.uv) * lodScale, ddy(input.uv) * lodScale);
    if (uParams.z > 0.5) {
        if (texel.a < 0.05) discard;
        return float4(0.0, 0.0, 0.0, lensDistance(input.worldPosition));
    }
    if (texel.a <= 0.0) discard;
    float3 encoded = saturate(texel.rgb / texel.a);
    float3 colour = encoded <= 0.04045 ? encoded / 12.92 : pow((encoded + 0.055) / 1.055, 2.4);
    colour = lightTwin(colour, px, footprint2, input, lightPool(input.worldPosition), uParams.x, uParams.y);
    // Premultiplied, as the blend takes it: a soft edge adds only its share.
    return float4(colour * texel.a, texel.a);
}
