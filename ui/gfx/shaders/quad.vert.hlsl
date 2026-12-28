#include "quad.hlsli"

struct Target {
    float2 size; // px
};
[[vk::push_constant]] ConstantBuffer<Target> target;

struct Instance {
    [[vk::location(0)]] float4 rect : RECT;
    [[vk::location(1)]] float4 uv : UV; // u0, v0, u1, v1, or a line's ends
    [[vk::location(2)]] float4 clip : CLIP;
    [[vk::location(3)]] float4 fill : FILL;
    [[vk::location(4)]] float4 edge : EDGE;
    [[vk::location(5)]] float4 shape : SHAPE;
};

Quad main(Instance i, uint vertex : SV_VertexID) {
    float2 corner = float2(vertex & 1, vertex >> 1);
    // Room for the antialiased edge, which lies half outside the shape, and for a soft one.
    // A glyph's edge is in its texels, so its quad stays as it is.
    float grow = i.shape.w == KIND_GLYPH ? 0 : 1 + i.shape.z;
    float2 at = i.rect.xy - grow + corner * (i.rect.zw + 2 * grow);

    Quad o;
    o.position = float4(at / target.size * 2 - 1, 0, 1);
    o.at = at;
    o.uv = lerp(i.uv.xy, i.uv.zw, (at - i.rect.xy) / max(i.rect.zw, 1e-3));
    o.rect = i.rect;
    o.clip = i.clip;
    o.fill = i.fill;
    o.edge = i.edge;
    o.shape = i.shape;
    o.line_ = i.uv;
    return o;
}
