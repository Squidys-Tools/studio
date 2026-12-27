//! The quads rain is drawn on: each drop a streak turned to the camera, each splash a ring
//! lying where the drop landed.
//!
//! Rain is drawn into the scene after the window and the raised elements, so they hide what
//! falls behind them. It leaves the scene's lens distance alone, so depth of field would
//! not blur it by its own distance; each drop is instead drawn as wide as its own circle of
//! confusion, and fainter by as much.

use crate::geometry::Vertex;
use crate::math::{CocInput, SENSOR_WIDTH_MM, coc_px};

/// The most drops and splashes one frame can hold.
pub const MAX_RAIN: usize = 6000;
/// A drop's width in pt, and the least it covers in output pixels.
const DROP_WIDTH_PT: f64 = 1.1;
const DROP_MIN_PX: f64 = 1.2;

/// A falling drop, from where it was a shutter ago to where it is. World space is in pt,
/// Y up, with the window centred on the origin.
#[derive(Clone, Copy, Debug)]
pub struct Streak {
    pub tail: [f64; 3],
    pub head: [f64; 3],
    pub alpha: f64,
}

/// The ring where a drop has landed.
#[derive(Clone, Copy, Debug)]
pub struct Splash {
    pub centre: [f64; 3],
    pub radius: f64,
    pub alpha: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Rain {
    pub streaks: Vec<Streak>,
    pub splashes: Vec<Splash>,
}

/// Where the frame is seen from.
pub(crate) struct View {
    pub lens: [f64; 3],
    pub focus: f64,
    pub focal_length_mm: f64,
    pub aperture: f64,
    pub width: u32,
    pub height: u32,
}

impl View {
    /// One output pixel's size in pt at `distance` from the lens.
    fn pixel(&self, distance: f64) -> f64 {
        distance * SENSOR_WIDTH_MM / self.focal_length_mm / f64::from(self.width)
    }

    /// The radius of the circle of confusion at `distance`, in output pixels.
    fn blur(&self, distance: f64) -> f64 {
        coc_px(CocInput {
            lens_distance_pt: distance,
            focus_distance_pt: self.focus,
            focal_length_mm: self.focal_length_mm,
            aperture: self.aperture,
            frame_width_px: self.width,
            frame_height_px: self.height,
        })
        .abs()
    }
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn along(a: [f64; 3], b: [f64; 3], k: f64) -> [f64; 3] {
    [a[0] + b[0] * k, a[1] + b[1] * k, a[2] + b[2] * k]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn length(a: [f64; 3]) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

fn vertex(p: [f64; 3], alpha: f64, splash: bool, uv: [f32; 2]) -> Vertex {
    Vertex { position: p.map(|v| v as f32), normal: [alpha as f32, f32::from(u8::from(splash)), 0.0], uv }
}

/// Four vertices for each splash and then each streak, in the winding of `QUAD_INDICES`.
pub(crate) fn vertices(rain: &Rain, view: &View) -> Vec<Vertex> {
    let mut out = Vec::with_capacity((rain.splashes.len() + rain.streaks.len()) * 4);
    for splash in &rain.splashes {
        let [x, y, z] = splash.centre;
        let r = splash.radius;
        for [u, v] in [[-1.0f32, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]] {
            // Just off the surface, so the depth test keeps it.
            let p = [x + r * f64::from(u), y + 0.3, z + r * f64::from(v)];
            out.push(vertex(p, splash.alpha, true, [u, v]));
        }
    }
    for streak in &rain.streaks {
        let fall = sub(streak.head, streak.tail);
        let to_lens = sub(view.lens, streak.head);
        let side = cross(fall, to_lens);
        let distance = length(to_lens).max(1.0);
        let pixel = view.pixel(distance);
        let sharp = DROP_WIDTH_PT.max(DROP_MIN_PX * pixel);
        let soft = view.blur(distance) * pixel;
        let blurred = sharp + 2.0 * soft;
        // The light of a drop spreads over its blur; a thin one dims as it falls below a pixel.
        let alpha = streak.alpha * (sharp / blurred).powf(0.8) * (DROP_WIDTH_PT / sharp).sqrt();
        // The blur rounds off the streak's ends as much as it widens its sides.
        let reach = soft / length(fall).max(1e-9);
        let (head, tail) = (along(streak.head, fall, reach), along(streak.tail, fall, -reach));
        // A drop falling straight at the lens has no side; it is too short to see anyway.
        let half = if length(side) > 1e-9 { blurred * 0.5 / length(side) } else { 0.0 };
        for [u, v] in [[-1.0f32, 0.0], [1.0, 0.0], [1.0, 1.0], [-1.0, 1.0]] {
            let end = if v > 0.5 { head } else { tail };
            out.push(vertex(along(end, side, half * f64::from(u)), alpha, false, [u, v]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> View {
        View { lens: [0.0, 600.0, 600.0], focus: 848.5, focal_length_mm: 50.0, aperture: 0.5, width: 1920, height: 1080 }
    }

    #[test]
    fn a_drop_out_of_focus_is_drawn_wider_and_fainter() {
        let at = |head: [f64; 3]| {
            let rain = Rain { streaks: vec![Streak { tail: along(head, [0.0, 1.0, 0.0], 14.0), head, alpha: 0.5 }], splashes: vec![] };
            let quad = vertices(&rain, &view());
            (f64::from(quad[1].position[0] - quad[0].position[0]).abs(), quad[0].normal[0])
        };
        let (sharp_width, sharp_alpha) = at([0.0, 0.0, 0.0]);
        let (soft_width, soft_alpha) = at([0.0, 450.0, 450.0]);
        assert!(soft_width > sharp_width * 2.0, "{soft_width} {sharp_width}");
        assert!(soft_alpha < sharp_alpha, "{soft_alpha} {sharp_alpha}");
    }
}
