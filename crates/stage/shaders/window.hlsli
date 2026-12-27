// The window's outline: 1440 x 900 pt with rounded corners, centred on the origin.
#define CORNER 12.0
float roundedBoxSdf(float2 p, float2 half_size, float corner) {
    float2 d = abs(p) - (half_size - corner);
    return length(max(d, 0.0)) + min(max(d.x, d.y), 0.0) - corner;
}
float windowSdf(float2 xz) {
    return roundedBoxSdf(xz, float2(720.0, 450.0), CORNER);
}
