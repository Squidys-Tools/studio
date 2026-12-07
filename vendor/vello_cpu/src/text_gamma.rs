// Added by studio's vello_cpu fork.
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Skia's gamma-correcting text mask pre-blend.
//!
//! Vello composites anti-aliased coverage with a linear blend in sRGB-encoded space.
//! Chromium's Skia does the same final blend, but first reshapes glyph coverage with
//! `SkMaskGamma`: a luminance-dependent contrast boost followed by the inverse of the
//! error the linear blend will make in sRGB. On Windows Chromium builds Skia with
//! `SK_GAMMA_CONTRAST=1.0` and sRGB gamma. This module reproduces that A8-mask math;
//! see `SkMaskGamma.cpp` upstream.

use vello_common::color::{AlphaColor, Srgb};

/// Chromium's Windows text contrast (`SK_GAMMA_CONTRAST=1.0`).
const CONTRAST: f32 = 1.0;

fn srgb_to_luma(x: f32) -> f32 {
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

fn luma_to_srgb(x: f32) -> f32 {
    if x <= 0.003_130_8 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

/// The three-bit canonical luminance index Skia uses for an A8 mask.
pub(crate) fn table_index(color: AlphaColor<Srgb>) -> u8 {
    let [r, g, b, _] = color.components;
    let luma = 0.2126 * srgb_to_luma(r) + 0.7152 * srgb_to_luma(g) + 0.0722 * srgb_to_luma(b);
    let luminance = (luma_to_srgb(luma) * 255.0).round().clamp(0.0, 255.0) as u8;
    luminance >> 5
}

/// Replicate the low three bits as Skia's `sk_t_scale255<3>` does.
fn canonical_luminance(index: u8) -> u8 {
    (index << 5) | (index << 2) | (index >> 1)
}

fn apply_contrast(coverage: f32, contrast: f32) -> f32 {
    coverage + (1.0 - coverage) * contrast * coverage
}

/// Build the coverage conversion table for one canonical luminance.
pub(crate) fn build_lut(index: u8) -> [u8; 256] {
    let src = f32::from(canonical_luminance(index)) / 255.0;
    let lin_src = srgb_to_luma(src);
    // Skia does not know the destination under the text, and guesses its inverse.
    let dst = 1.0 - src;
    let lin_dst = srgb_to_luma(dst);
    // Contrast tapers off as the source approaches white.
    let contrast = CONTRAST * lin_dst;
    let near_midpoint = (src - dst).abs() < 1.0 / 256.0;

    let mut table = [0; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let raw = i as f32 / 255.0;
        let coverage = apply_contrast(raw, contrast);
        let corrected = if near_midpoint {
            // The correcting quotient is unstable when source and destination meet.
            coverage
        } else {
            let lin_out = lin_src * coverage + (1.0 - coverage) * lin_dst;
            let wanted = luma_to_srgb(lin_out);
            // Undo the linear blend the blitter is about to perform.
            (wanted - dst) / (src - dst)
        };
        *slot = (corrected.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    table
}

/// Apply a luminance table to newly rasterized coverage bytes.
pub(crate) fn correct_alphas(alphas: &mut [u8], index: u8) {
    let table = build_lut(index);
    for alpha in alphas {
        *alpha = table[usize::from(*alpha)];
    }
}

#[cfg(test)]
mod tests {
    use super::{build_lut, table_index};
    use vello_common::color::{AlphaColor, Srgb};

    #[test]
    fn white_coverage_is_lifted_and_black_is_nearly_linear() {
        let white = build_lut(table_index(AlphaColor::<Srgb>::new([1.0, 1.0, 1.0, 1.0])));
        let black = build_lut(table_index(AlphaColor::<Srgb>::new([0.0, 0.0, 0.0, 1.0])));
        assert_eq!(white[128], 188);
        assert!(black[128] < 128);
        assert!(black[128] > 110);
    }
}
