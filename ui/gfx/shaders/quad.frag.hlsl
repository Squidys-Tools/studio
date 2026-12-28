#include "quad.hlsli"

[[vk::binding(0, 0)]] Texture2D image;
[[vk::binding(1, 0)]] SamplerState linear_clamp;

// The distance from `p` to a box around the origin with rounded corners, negative inside.
float box_distance(float2 p, float2 half_size, float radius) {
    float2 q = abs(p) - half_size + radius;
    return length(max(q, 0)) + min(max(q.x, q.y), 0) - radius;
}

float line_distance(float2 p, float2 a, float2 b) {
    float2 ab = b - a;
    float along = saturate(dot(p - a, ab) / max(dot(ab, ab), 1e-6));
    return length(p - a - ab * along);
}

// Colors blend as CSS has them, on encoded sRGB values. The result is premultiplied.
float4 main(Quad q) : SV_Target {
    if (any(q.at < q.clip.xy) || any(q.at >= q.clip.zw)) return 0;
    int kind = int(q.shape.w + 0.5);
    float4 fill = float4(q.fill.rgb * q.fill.a, q.fill.a);
    float4 texel = image.SampleLevel(linear_clamp, q.uv, 0);
    if (kind == KIND_GLYPH) return fill * texel.r;
    if (kind == KIND_LINE) {
        return fill * saturate(q.shape.x - line_distance(q.at, q.line_.xy, q.line_.zw) + 0.5);
    }
    if (kind == KIND_IMAGE) fill *= float4(texel.rgb, 1);

    float2 half_size = q.rect.zw / 2;
    float radius = min(q.shape.x, min(half_size.x, half_size.y));
    float d = box_distance(q.at - q.rect.xy - half_size, half_size, radius);
    float border = q.shape.y;
    if (border > 0) {
        float4 edge = float4(q.edge.rgb * q.edge.a, q.edge.a);
        float on_edge = saturate(d + border + 0.5);
        // The border lies over the fill, as in CSS.
        fill = lerp(fill, edge + fill * (1 - edge.a), on_edge);
    }
    float soft = q.shape.z;
    float cover = soft > 0 ? 1 - smoothstep(-soft, soft, d) : saturate(0.5 - d);
    return fill * cover;
}
