cbuffer SceneCB : register(b0) {
    row_major float4x4 View;
    row_major float4x4 Projection;
    float2 uLightCentre;
    float uLightSigma;
    float scenePad0;
    float2 uLightRange;
    float2 scenePad1;
    float3 uLensPosition;
    float scenePad2;
};
cbuffer ObjectCB : register(b1) {
    row_major float4x4 World;
    float4 uColor;
    float4 uParams;
};
