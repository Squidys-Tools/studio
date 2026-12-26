cbuffer PostCB : register(b0) {
    float uFocus;
    float uFocalPt;
    float uFocalMm;
    float uAperture;
    float uPxPerMm;
    float uMaxCocPx;
    float2 uTexel;
};
float cocPx(float dist) {
    float ratio = uFocalPt * (dist - uFocus) / ((uFocus - uFocalPt) * max(dist, 1.0));
    float px = uAperture * uFocalMm * ratio * uPxPerMm;
    return clamp(px, -uMaxCocPx, uMaxCocPx);
}
