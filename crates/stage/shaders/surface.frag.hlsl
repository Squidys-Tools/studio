#include "scene_pixel.hlsli"

#define CORNER 12.0
float windowSdf(float2 xz) {
    float2 d = abs(xz) - float2(720.0 - CORNER, 450.0 - CORNER);
    return length(max(d, 0.0)) + min(max(d.x, d.y), 0.0) - CORNER;
}
float contactShadow(float2 xz, float lift) {
    float penumbra = 10.0 + lift * 1.6;
    float inside = 1.0 - smoothstep(-penumbra, penumbra, windowSdf(xz));
    float strength = 0.8 * exp(-lift / 300.0);
    return 1.0 - inside * strength;
}
float radialFalloff(float2 xz) {
    float r = length(xz);
    return clamp(exp(-max(r - 500.0, 0.0) / 1500.0), 0.0, 1.0);
}
float4 main(PSIn input) : SV_Target0 {
    float lift = uParams.x;
    float light = lightPool(input.worldPosition) * contactShadow(input.worldPosition.xz, lift);
    float3 rgb = uColor.rgb * light * radialFalloff(input.worldPosition.xz);
    return float4(rgb, lensDistance(input.worldPosition));
}
