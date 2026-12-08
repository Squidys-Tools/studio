//! Embedded HLSL. The snippets are concatenated at runtime rather than using `#include`,
//! matching the port plan; the DoF tap count is a compile-time define.

pub const SCENE_VERTEX: &str = r#"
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
struct VSIn {
    float3 position : POSITION;
    float3 normal : NORMAL;
    float2 uv : TEXCOORD0;
};
struct VSOut {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
    float3 worldPosition : TEXCOORD1;
    float3 worldNormal : TEXCOORD2;
};
VSOut main(VSIn input) {
    VSOut output;
    float4 world = mul(float4(input.position, 1.0), World);
    output.worldPosition = world.xyz;
    output.worldNormal = normalize(mul(float4(input.normal, 0.0), World).xyz);
    output.uv = input.uv;
    float4 view = mul(world, View);
    output.position = mul(view, Projection);
    return output;
}
"#;

pub const LIGHT_POOL: &str = r#"
float lightPool(float3 worldPosition) {
    float2 d = worldPosition.xz - uLightCentre;
    float g = exp(-dot(d, d) / (2.0 * uLightSigma * uLightSigma));
    return lerp(uLightRange.x, uLightRange.y, g);
}
float lensDistance(float3 worldPosition) {
    return distance(worldPosition, uLensPosition);
}
"#;

pub const SCENE_UNIFORMS: &str = r#"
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
"#;

pub const SURFACE_PIXEL: &str = r#"
struct PSIn {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
    float3 worldPosition : TEXCOORD1;
    float3 worldNormal : TEXCOORD2;
};
#define CORNER 12.0
float windowSdf(float2 xz) {
    float2 d = abs(xz) - float2(720.0 - CORNER, 450.0 - CORNER);
    return length(max(d, 0.0)) + min(max(d.x, d.y), 0.0) - CORNER;
}
float contactShadow(float2 xz, float lift) {
    float penumbra = 10.0 + lift * 1.6;
    float inside = 1.0 - smoothstep(-penumbra, penumbra, windowSdf(xz));
    float strength = 0.8 * exp(-lift / 300.0);
    return 1.0 - inside * strength;
}
float radialFalloff(float2 xz) {
    float r = length(xz);
    return clamp(exp(-max(r - 500.0, 0.0) / 1500.0), 0.0, 1.0);
}
float4 main(PSIn input) : SV_Target0 {
    float lift = uParams.x;
    float light = lightPool(input.worldPosition) * contactShadow(input.worldPosition.xz, lift);
    float3 rgb = uColor.rgb * light * radialFalloff(input.worldPosition.xz);
    return float4(rgb, lensDistance(input.worldPosition));
}
"#;

pub const EDGE_PIXEL: &str = r#"
struct PSIn {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
    float3 worldPosition : TEXCOORD1;
    float3 worldNormal : TEXCOORD2;
};
float4 main(PSIn input) : SV_Target0 {
    float3 rgb = uColor.rgb * lightPool(input.worldPosition);
    return float4(rgb, lensDistance(input.worldPosition));
}
"#;

pub const WINDOW_PIXEL: &str = r#"
Texture2D uFrame : register(t0);
SamplerState frameSampler : register(s0);
struct PSIn {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
    float3 worldPosition : TEXCOORD1;
    float3 worldNormal : TEXCOORD2;
};
static const float2 TWIN_PX = float2(2880.0, 1800.0);
static const float2 TWIN_PT = float2(1440.0, 900.0);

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

float4 main(PSIn input) : SV_Target0 {
    float subpixel = uParams.x;
    float glassSheen = uParams.y;
    float2 px = input.uv * TWIN_PX;
    float2 cell = floor(px) + 0.5;
    float2 fraction = px - floor(px);
    float2 footprint2 = abs(ddx(px)) + abs(ddy(px));
    float footprint = max(footprint2.x, footprint2.y);

    float2 snap = float2(1.0, 1.0) - smoothstep(float2(0.5, 0.5), float2(1.0, 1.0), footprint2);
    float2 sampleUv = lerp(input.uv, cell / TWIN_PX, snap);
    float lodScale = exp2(-0.35);
    float3 colour = uFrame.SampleGrad(frameSampler, sampleUv, ddx(input.uv) * lodScale, ddy(input.uv) * lodScale).rgb;

    float fac = (1.0 - smoothstep(0.1, 0.3, footprint)) * subpixel;
    float3 mask = subpixelMask(fraction, footprint2);
    colour = lerp(colour, colour * mask, fac);

    float pool = lightPool(input.worldPosition);
    colour *= pool;

    float3 n = normalize(input.worldNormal);
    float3 v = normalize(uLensPosition - input.worldPosition);
    float fresnel = pow(clamp(1.0 - dot(n, v), 0.0, 1.0), 4.0);
    colour += float3(glassSheen, glassSheen, glassSheen) * fresnel * pool;

    float2 pt = input.uv * TWIN_PT;
    float edgeDistance = min(min(pt.x, TWIN_PT.x - pt.x), min(pt.y, TWIN_PT.y - pt.y));
    float rim = 1.0 - smoothstep(0.0, 1.6, edgeDistance);
    colour += float3(0.012, 0.012, 0.012) * rim * pool;

    return float4(colour, lensDistance(input.worldPosition));
}
"#;

pub const PASS_VERTEX: &str = r#"
struct VSOut {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};
VSOut main(uint id : SV_VertexID) {
    float2 p = float2(id == 1 ? 3.0 : -1.0, id == 2 ? 3.0 : -1.0);
    VSOut output;
    output.position = float4(p, 0.0, 1.0);
    // D3D texture v grows down the render target, unlike WebGL's bottom-up target memory.
    output.uv = float2(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return output;
}
"#;

pub const POST_VERTEX_INPUT: &str = r#"
struct PSIn {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};
"#;

pub const COC_UNIFORMS: &str = r#"
cbuffer PostCB : register(b0) {
    float uFocus;
    float uFocalPt;
    float uFocalMm;
    float uAperture;
    float uPxPerMm;
    float uMaxCocPx;
    float2 postPad;
};
float cocPx(float dist) {
    float ratio = uFocalPt * (dist - uFocus) / ((uFocus - uFocalPt) * max(dist, 1.0));
    float px = uAperture * uFocalMm * ratio * uPxPerMm;
    return clamp(px, -uMaxCocPx, uMaxCocPx);
}
"#;

pub const COC_PIXEL: &str = r#"
Texture2D tScene : register(t0);
SamplerState inputSampler : register(s0);
float4 main(PSIn input) : SV_Target0 {
    float px = cocPx(tScene.Sample(inputSampler, input.uv).a);
    float n = px / uMaxCocPx;
    return float4(n, abs(n), 0.0, 1.0);
}
"#;

pub const DEPTH_VIZ_PIXEL: &str = r#"
Texture2D tScene : register(t0);
SamplerState inputSampler : register(s0);
cbuffer PostCB : register(b0) {
    float uFocus;
    float3 depthPad;
};
float4 main(PSIn input) : SV_Target0 {
    float d = tScene.Sample(inputSampler, input.uv).a;
    float v = 1.0 - clamp(d / (2.0 * uFocus), 0.0, 1.0);
    return float4(v, v, v, 1.0);
}
"#;

pub const COC_VIZ_PIXEL: &str = r#"
Texture2D tCoc : register(t0);
SamplerState inputSampler : register(s0);
float4 main(PSIn input) : SV_Target0 {
    float c = tCoc.Sample(inputSampler, input.uv).r;
    float a = clamp(abs(c), 0.0, 1.0);
    float3 navy = float3(0.03, 0.04, 0.14);
    float3 purple = float3(0.42, 0.10, 0.66);
    float3 pink = float3(0.98, 0.23, 0.55);
    float3 hue = lerp(purple, pink, smoothstep(0.35, 1.0, a));
    return float4(lerp(navy, hue, pow(a, 0.55)), 1.0);
}
"#;

pub const DOF_PIXEL: &str = r#"
Texture2D tScene : register(t0);
SamplerState inputSampler : register(s0);
cbuffer TapCB : register(b1) {
    float4 uTaps[TAPS];
};
float4 main(PSIn input) : SV_Target0 {
    float4 center = tScene.Sample(inputSampler, input.uv);
    float centerCoc = cocPx(center.a);
    float radius = max(abs(centerCoc), 1.0);
    if (radius <= 1.5) {
        return float4(center.rgb, 1.0);
    }
    float2 gl = float2(input.position.x, (1.0 / uTexel.y) - input.position.y);
    float3 hj = frac(float3(gl.x * 0.1031, gl.y * 0.103, 0.0973));
    hj += dot(hj, hj.yzx + 33.33);
    float jitter = frac((hj.x + hj.y) * hj.z) * 6.2831853;
    float cj = cos(jitter);
    float sj = sin(jitter);
    float3 acc = center.rgb;
    float norm = 1.0;
    // SampleLevel, not Sample: a gradient sample after the early return makes fxc
    // unroll all the taps, and a 256-tap unroll takes minutes to compile.
    [loop]
    for (int i = 0; i < TAPS; i++) {
        float4 tap = uTaps[i];
        float2 rt = float2(tap.x * cj - tap.y * sj, tap.x * sj + tap.y * cj);
        float dist = tap.z * radius;
        // The spiral is in GL space (y up); uv runs down.
        float2 offset = float2(rt.x, -rt.y) * radius * uTexel;
        float4 s = tScene.SampleLevel(inputSampler, input.uv + offset, 0.0);
        float tapCoc = cocPx(s.a);
        float cover = clamp((abs(tapCoc) - dist) / 1.5, 0.0, 1.0);
        acc += s.rgb * cover;
        norm += clamp((radius - dist) / 1.5, 0.0, 1.0);
    }
    return float4(acc / norm, 1.0);
}
"#;

pub const DOF_UNIFORMS: &str = r#"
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
"#;

pub const BLOOM_PREFILTER_PIXEL: &str = r#"
Texture2D tDof : register(t0);
SamplerState inputSampler : register(s0);
cbuffer PostCB : register(b0) {
    float2 uTexel;
    float uThreshold;
    float uKnee;
};
float scaleOf(float x) {
    float soft = clamp(x - uThreshold + uKnee, 0.0, 2.0 * uKnee);
    float quadratic = soft * soft / (4.0 * uKnee);
    return max(quadratic, x - uThreshold) / max(x, 1e-4);
}
float4 main(PSIn input) : SV_Target0 {
    float3 c = float3(0.0, 0.0, 0.0);
    c += tDof.Sample(inputSampler, input.uv + uTexel * float2(-0.5, -0.5)).rgb;
    c += tDof.Sample(inputSampler, input.uv + uTexel * float2(0.5, -0.5)).rgb;
    c += tDof.Sample(inputSampler, input.uv + uTexel * float2(-0.5, 0.5)).rgb;
    c += tDof.Sample(inputSampler, input.uv + uTexel * float2(0.5, 0.5)).rgb;
    c *= 0.25;
    float3 scale = float3(scaleOf(c.r), scaleOf(c.g), scaleOf(c.b));
    return float4(c * scale, 1.0);
}
"#;

pub const BLUR9: &str = r#"
float3 blur9(Texture2D tex, SamplerState samp, float2 uv, float2 texel) {
    float3 acc = tex.Sample(samp, uv).rgb * 4.0;
    acc += tex.Sample(samp, uv + texel * float2(-1.0, 0.0)).rgb * 2.0;
    acc += tex.Sample(samp, uv + texel * float2(1.0, 0.0)).rgb * 2.0;
    acc += tex.Sample(samp, uv + texel * float2(0.0, -1.0)).rgb * 2.0;
    acc += tex.Sample(samp, uv + texel * float2(0.0, 1.0)).rgb * 2.0;
    acc += tex.Sample(samp, uv + texel * float2(-1.0, -1.0)).rgb;
    acc += tex.Sample(samp, uv + texel * float2(1.0, -1.0)).rgb;
    acc += tex.Sample(samp, uv + texel * float2(-1.0, 1.0)).rgb;
    acc += tex.Sample(samp, uv + texel * float2(1.0, 1.0)).rgb;
    return acc / 16.0;
}
"#;

pub const BLOOM_DOWN_PIXEL: &str = r#"
Texture2D tInput : register(t0);
SamplerState inputSampler : register(s0);
cbuffer PostCB : register(b0) {
    float2 uTexel;
    float2 bloomPad;
};
float4 main(PSIn input) : SV_Target0 {
    return float4(blur9(tInput, inputSampler, input.uv, uTexel), 1.0);
}
"#;

pub const BLOOM_UP_PIXEL: &str = r#"
Texture2D tInput : register(t0);
Texture2D tAdd : register(t1);
SamplerState inputSampler : register(s0);
cbuffer PostCB : register(b0) {
    float2 uTexel;
    float2 bloomPad;
};
float4 main(PSIn input) : SV_Target0 {
    return float4(blur9(tInput, inputSampler, input.uv, uTexel) + tAdd.Sample(inputSampler, input.uv).rgb, 1.0);
}
"#;

pub const FINAL_PIXEL: &str = r#"
Texture2D tDof : register(t0);
Texture2D tBloom : register(t1);
Texture2D tTitles : register(t2);
SamplerState inputSampler : register(s0);
cbuffer PostCB : register(b0) {
    float2 uResolution;
    float uExposure;
    float uBloom;
    float uShoulder;
    float uVignette;
    float uGrain;
    float uFade;
    float uFrame;
    float3 finalPad;
};
float filmic(float x, float k) {
    return x <= 0.0 ? 0.0 : (x * (1.0 + k)) / (1.0 + k * x);
}
float3 linearToSrgb(float3 c) {
    return lerp(c * 12.92, 1.055 * pow(c, 1.0 / 2.4) - 0.055, step(0.0031308, c));
}
float grainHash(float2 xy, float frame) {
    float3 p = frac(float3(xy.x * 0.1031, xy.y * 0.103, frame * 0.0973));
    p += dot(p, p.yzx + 33.33);
    return frac((p.x + p.y) * p.z);
}
float4 main(PSIn input) : SV_Target0 {
    float3 c = (tDof.Sample(inputSampler, input.uv).rgb + tBloom.Sample(inputSampler, input.uv).rgb * uBloom) * uExposure;
    c = float3(filmic(c.r, uShoulder), filmic(c.g, uShoulder), filmic(c.b, uShoulder));
    float2 q = input.uv - 0.5;
    q.x *= uResolution.x / uResolution.y;
    float vign = smoothstep(0.5, 1.05, length(q) * 2.0);
    c *= 1.0 - uVignette * vign;
    c = linearToSrgb(clamp(c, 0.0, 1.0));
    float2 gl = float2(input.position.x, uResolution.y - input.position.y);
    c += (grainHash(gl, fmod(uFrame, 2048.0)) - 0.5) * uGrain * 0.5;
    c *= 1.0 - uFade;
    float4 title = tTitles.Sample(inputSampler, input.uv);
    c = c * (1.0 - title.a) + clamp(title.rgb, 0.0, 1.0);
    return float4(c, 1.0);
}
"#;

pub const COPY_PIXEL: &str = r#"
Texture2D tInput : register(t0);
SamplerState inputSampler : register(s0);
float4 main(PSIn input) : SV_Target0 {
    return float4(tInput.Sample(inputSampler, input.uv).rgb, 1.0);
}
"#;
