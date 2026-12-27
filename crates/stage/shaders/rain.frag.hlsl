// A falling drop's streak, or the ring it leaves where it lands. Premultiplied light over
// the scene, whose lens distance stays.
#include "scene_pixel.hlsli"

// worldNormal: opacity, and 1 for a splash. uv: for a drop, across it in -1..1 and from its
// tail at 0 to its head at 1; for a splash, both in -1..1 from its centre.
float4 main(PSIn input) : SV_Target0 {
    float shape;
    if (input.worldNormal.y > 0.5) {
        float r = length(input.uv);
        shape = smoothstep(0.6, 0.85, r) * (1.0 - smoothstep(0.85, 1.0, r));
    } else {
        float across = 1.0 - smoothstep(0.0, 1.0, abs(input.uv.x));
        float along = smoothstep(0.0, 0.6, input.uv.y) * (1.0 - smoothstep(0.7, 1.0, input.uv.y));
        shape = across * along;
    }
    float a = saturate(input.worldNormal.x * shape);
    float3 colour = float3(0.55, 0.68, 0.86) * (0.35 + lightPool(input.worldPosition));
    return float4(colour * a, a);
}
