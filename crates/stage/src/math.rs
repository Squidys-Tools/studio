//! Pure Rust twins of the pipeline's shader maths, ported from inkling's
//! `tools/studio/src/post/math.ts`.

pub const SENSOR_WIDTH_MM: f64 = 36.0;
pub const MAX_BLUR_FRACT: f64 = 0.045;
pub const TAPS_FULL: usize = 256;
pub const TAPS_SCRUB: usize = 64;
pub const FAR_DISTANCE_PT: f32 = 60000.0;
pub const MM_PER_PT: f64 = 25.4 / 72.0;

pub fn fov_from_focal_length(focal_length_mm: f64, width_px: u32, height_px: u32) -> f64 {
    let sensor_height_mm = SENSOR_WIDTH_MM * (height_px as f64 / width_px as f64);
    2.0 * (sensor_height_mm / (2.0 * focal_length_mm)).atan() * 180.0 / std::f64::consts::PI
}

#[derive(Clone, Copy, Debug)]
pub struct CocInput {
    pub lens_distance_pt: f64,
    pub focus_distance_pt: f64,
    pub focal_length_mm: f64,
    pub aperture: f64,
    pub frame_width_px: u32,
    pub frame_height_px: u32,
}

/// Thin-lens circle of confusion in output pixels, signed (near negative, far positive),
/// clamped to ±4.5% of the frame height.
pub fn coc_px(input: CocInput) -> f64 {
    let d = input.lens_distance_pt.max(1.0);
    let focus = input.focus_distance_pt;
    let f_pt = input.focal_length_mm / MM_PER_PT;
    let ratio = (f_pt * (d - focus)) / ((focus - f_pt) * d);
    let mm = input.aperture * input.focal_length_mm * ratio;
    let px = (mm / SENSOR_WIDTH_MM) * input.frame_width_px as f64;
    let max_px = MAX_BLUR_FRACT * input.frame_height_px as f64;
    px.clamp(-max_px, max_px) + 0.0
}

pub const GOLDEN_ANGLE: f64 = 2.399963229728653;

pub fn golden_tap(i: usize, count: usize) -> (f64, f64) {
    let radius = ((i as f64 + 0.5) / count as f64).sqrt();
    let theta = i as f64 * GOLDEN_ANGLE;
    (radius * theta.cos(), radius * theta.sin())
}

pub fn filmic_shoulder(x: f64, knee: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    (x * (1.0 + knee)) / (1.0 + knee * x)
}

pub fn grain_hash(x: f64, y: f64, frame: f64) -> f64 {
    let fract = |v: f64| v - v.floor();
    let mut px = fract(x * 0.1031);
    let mut py = fract(y * 0.103);
    let mut pz = fract(frame * 0.0973);
    let d = px * (py + 33.33) + py * (pz + 33.33) + pz * (px + 33.33);
    px += d;
    py += d;
    pz += d;
    fract((px + py) * pz)
}

pub fn bloom_soft_knee_scale(x: f64, threshold: f64, knee: f64) -> f64 {
    if x <= 1e-4 {
        return 0.0;
    }
    let soft = (x - threshold + knee).clamp(0.0, 2.0 * knee);
    let quadratic = (soft * soft) / (4.0 * knee);
    quadratic.max(x - threshold) / x
}

// Window material constants from windowMaterial.ts.
pub const SUBPIXEL_STRIPES: f64 = 3.0;
pub const SUBPIXEL_GAP: f64 = 0.055;
pub const SUBPIXEL_ROWS: (f64, f64) = (0.07, 0.93);
pub const SUBPIXEL_FILL: f64 = ((1.0 - 2.0 * SUBPIXEL_GAP) / SUBPIXEL_STRIPES) * (SUBPIXEL_ROWS.1 - SUBPIXEL_ROWS.0);
pub const SUBPIXEL_GAIN: f64 = 1.0 / SUBPIXEL_FILL;
pub const SUBPIXEL_GLOW: f64 = 0.06;
pub const DETAIL_FADE_IN: f64 = 0.1;
pub const DETAIL_FADE_OUT: f64 = 0.3;
pub const MIP_BIAS: f64 = -0.35;
pub const GLASS_FRESNEL_POWER: f64 = 4.0;
pub const RIM_WIDTH: f64 = 1.6;
pub const RIM_INTENSITY: f64 = 0.012;
pub const FRAME_ANISOTROPY: u32 = 8;
