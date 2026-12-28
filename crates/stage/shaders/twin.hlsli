// How the app's pixels are lit, on the window and on a raised element alike.
static const float2 TWIN_PX = float2(2880.0, 1800.0);

float3 subpixelMask(float2 fraction, float2 footprint) {
    float aaRows = max(0.5 * footprint.y, 1e-4);
    float litRows = smoothstep(0.07 - aaRows, 0.07 + aaRows, fraction.y)
        * (1.0 - smoothstep(0.93 - aaRows, 0.93 + aaRows, fraction.y));
    float stripe = floor(fraction.x * 3.0);
    float lx = fraction.x * 3.0 - stripe;
    float aa = max(0.5 * footprint.x * 3.0, 1e-4);
    float lit = smoothstep(0.055 - aa, 0.055 + aa, lx)
        * (1.0 - smoothstep(1.0 - 0.055 - aa, 1.0 - 0.055 + aa, lx));
    lit *= litRows;
    float3 channel = stripe < 1.0 ? float3(1.0, 0.0, 0.0) : stripe < 2.0 ? float3(0.0, 1.0, 0.0) : float3(0.0, 0.0, 1.0);
    return channel * lit * 3.3783784 + float3(0.06, 0.06, 0.06);
}

// Where to sample at `px` (twin pixels): pixel centres while one twin pixel covers the
// screen pixel or more.
float2 snappedPx(float2 px, float2 footprint) {
    float2 snap = float2(1.0, 1.0) - smoothstep(float2(0.5, 0.5), float2(1.0, 1.0), footprint);
    return lerp(px, floor(px) + 0.5, snap);
}

// The app's linear `colour` at twin pixel `px`, through the subpixel grid, the light pool
// and the glass sheen. `pool` is `lightPool` of the point.
float3 lightTwin(float3 colour, float2 px, float2 footprint2, PSIn input, float pool, float subpixel, float glassSheen) {
    float footprint = max(footprint2.x, footprint2.y);
    float fac = (1.0 - smoothstep(0.1, 0.3, footprint)) * subpixel;
    float3 mask = subpixelMask(px - floor(px), footprint2);
    colour = lerp(colour, colour * mask, fac);
    colour *= pool;

    float3 n = normalize(input.worldNormal);
    float3 v = normalize(uLensPosition - input.worldPosition);
    float fresnel = pow(clamp(1.0 - dot(n, v), 0.0, 1.0), 4.0);
    return colour + float3(glassSheen, glassSheen, glassSheen) * fresnel * pool;
}
