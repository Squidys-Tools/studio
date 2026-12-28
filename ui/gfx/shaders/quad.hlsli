// One quad: a rounded box, a glyph, an image or a line, in px from the top left.
struct Quad {
    float4 position : SV_Position;
    [[vk::location(0)]] float2 at : AT;                     // px in the target
    [[vk::location(1)]] float2 uv : UV;
    [[vk::location(2)]] nointerpolation float4 rect : RECT;   // x, y, width, height
    [[vk::location(3)]] nointerpolation float4 clip : CLIP;   // x0, y0, x1, y1
    [[vk::location(4)]] nointerpolation float4 fill : FILL;
    [[vk::location(5)]] nointerpolation float4 edge : EDGE;
    [[vk::location(6)]] nointerpolation float4 shape : SHAPE; // radius, border, softness, kind
    [[vk::location(7)]] nointerpolation float4 line_ : LINE;  // a line's ends, px
};

#define KIND_BOX 0
#define KIND_GLYPH 1
#define KIND_IMAGE 2
#define KIND_LINE 3
