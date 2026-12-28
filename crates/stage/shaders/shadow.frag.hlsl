// The soft shadow a raised element throws on the window. Its alpha darkens what is there.
#include "scene_pixel.hlsli"
#include "window.hlsli"

// uColor: the shadow's centre and half size on the window. uParams: penumbra, strength.
float4 main(PSIn input) : SV_Target0 {
    float2 xz = input.worldPosition.xz;
    float penumbra = uParams.x;
    float sdf = roundedBoxSdf(xz - uColor.xy, uColor.zw, min(CORNER, min(uColor.z, uColor.w)));
    float inside = 1.0 - smoothstep(-penumbra, penumbra, sdf);
    float onWindow = 1.0 - smoothstep(-0.5, 0.5, windowSdf(xz));
    return float4(0.0, 0.0, 0.0, uParams.y * inside * onWindow);
}
