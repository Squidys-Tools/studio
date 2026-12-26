struct VSOut {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};
VSOut main(uint id : SV_VertexID) {
    float2 p = float2(id == 1 ? 3.0 : -1.0, id == 2 ? 3.0 : -1.0);
    VSOut output;
    output.position = float4(p, 0.0, 1.0);
    // Texture v grows down the render target, unlike WebGL's bottom-up target memory.
    output.uv = float2(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return output;
}
