#include "scene_pixel.hlsli"

float4 main(PSIn input) : SV_Target0 {
    float3 rgb = uColor.rgb * lightPool(input.worldPosition);
    return float4(rgb, lensDistance(input.worldPosition));
}
