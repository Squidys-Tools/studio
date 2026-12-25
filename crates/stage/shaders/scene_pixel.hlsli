#include "scene.hlsli"

struct PSIn {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
    float3 worldPosition : TEXCOORD1;
    float3 worldNormal : TEXCOORD2;
};

float lightPool(float3 worldPosition) {
    float2 d = worldPosition.xz - uLightCentre;
    float g = exp(-dot(d, d) / (2.0 * uLightSigma * uLightSigma));
    return lerp(uLightRange.x, uLightRange.y, g);
}
float lensDistance(float3 worldPosition) {
    return distance(worldPosition, uLensPosition);
}
