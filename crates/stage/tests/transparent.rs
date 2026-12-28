//! Transparent renders: straight alpha round the window, and the same window as opaque.

use stage::lens::CameraPose;
use stage::{Lift, Options, Pass, Rain, Splash, Stage, StageState, Streak};

const W: u32 = 160;
const H: u32 = 90;

/// The window small in the middle of the frame, sharp and without grain or vignette.
fn state() -> StageState {
    StageState {
        camera: CameraPose {
            focal_length: 50.0,
            distance: 4000.0,
            elevation: 70.0,
            azimuth: -10.0,
            roll: 0.0,
            target: (720.0, 450.0),
        },
        focus_distance: 4000.0,
        blur: 0.0,
        light_centre: (720.0, 450.0),
        light_sigma: 900.0,
        light_edge: 0.5,
        light_peak: 1.1,
        exposure: 1.0,
        bloom: 0.0,
        shoulder: 0.22,
        vignette: 0.0,
        grain: 0.0,
        fade: 0.0,
        subpixel: 0.0,
        glass_sheen: 0.0,
        // Off the ground, which would otherwise fight it for depth from this far.
        lift: 40.0,
        frame: 0,
        transparent: false,
    }
}

fn stage() -> Stage {
    let mut stage = Stage::new(W, H, Options { taps: 32, msaa: 4, software: true }).unwrap();
    stage.set_twin(&vec![160; 2880 * 1800 * 4], 2880, 1800).unwrap();
    stage
}

fn clear(stage: &mut Stage, state: &StageState) -> Vec<[u8; 4]> {
    let state = StageState { transparent: true, ..*state };
    stage.render(&state).unwrap().chunks_exact(4).map(|p| p.try_into().unwrap()).collect()
}

fn at(pixels: &[[u8; 4]], x: u32, y: u32) -> [u8; 4] {
    pixels[(y * W + x) as usize]
}

fn count(pixels: &[[u8; 4]], keep: impl Fn(u8) -> bool) -> usize {
    pixels.iter().filter(|p| keep(p[3])).count()
}

#[test]
fn only_the_window_covers_and_it_looks_as_in_an_opaque_frame() {
    let mut stage = stage();
    let state = state();
    let opaque = stage.render(&state).unwrap();
    let pixels = clear(&mut stage, &state);

    for (x, y) in [(0, 0), (W - 1, 0), (0, H - 1), (W - 1, H - 1)] {
        assert_eq!(at(&pixels, x, y), [0; 4], "corner {x},{y}");
    }
    assert_eq!(at(&pixels, W / 2, H / 2)[3], 255);
    let solid = count(&pixels, |a| a == 255);
    let soft = count(&pixels, |a| a > 0 && a < 255);
    assert!(solid > 1000 && soft > 20, "{solid} solid, {soft} edge pixels");
    // Depth of field with no blur still takes the neighbours along the edge, so compare
    // where every neighbour is solid.
    for y in 2..H - 2 {
        for x in 2..W - 2 {
            let inside = (y - 2..=y + 2).all(|j| (x - 2..=x + 2).all(|i| at(&pixels, i, j)[3] == 255));
            let i = ((y * W + x) * 4) as usize;
            if inside {
                for c in 0..3 {
                    assert!(at(&pixels, x, y)[c].abs_diff(opaque[i + c]) <= 1, "{x},{y}");
                }
            }
        }
    }
    // The same stage still renders opaque frames as before.
    assert!(stage.render(&state).unwrap() == opaque);
}

#[test]
fn blur_softens_the_edge_but_not_the_inside() {
    let mut stage = stage();
    let sharp = state();
    let blurred = StageState { blur: 1.0, focus_distance: 2000.0, ..sharp };
    let soft = |a: u8| a > 8 && a < 247;
    let before = count(&clear(&mut stage, &sharp), soft);
    let after = clear(&mut stage, &blurred);
    assert!(count(&after, soft) > before * 2, "{before} then {}", count(&after, soft));
    assert_eq!(at(&after, W / 2, H / 2)[3], 255);
    assert_eq!(at(&after, 0, 0), [0; 4]);
}

#[test]
fn a_raised_element_and_rain_cover_what_is_behind_the_window() {
    let mut stage = stage();
    let state = state();
    let bare = clear(&mut stage, &state);
    let added = |pixels: &[[u8; 4]]| bare.iter().zip(pixels).filter(|(b, p)| b[3] == 0 && p[3] > 8).count();

    // A red element hanging off the window's right side, high above it.
    stage
        .set_lifts(vec![Lift {
            rgba: [200, 0, 0, 255].repeat(800 * 600),
            origin: [2080, 600],
            size: [800, 600],
            border_box: [2080.0, 600.0, 2880.0, 1200.0],
            height: 700.0,
        }])
        .unwrap();
    let raised = clear(&mut stage, &state);
    assert!(added(&raised) > 50, "the raised element does not cover: {}", added(&raised));
    assert!(raised.iter().any(|p| p[3] == 255 && p[0] > 60 && p[1] < 20), "it is not solid red");
    stage.set_lifts(Vec::new()).unwrap();

    // A splash on the unseen ground and a drop above it, both left of the window.
    stage
        .set_rain(Rain {
            splashes: vec![Splash { centre: [-1100.0, 0.0, 0.0], radius: 150.0, alpha: 1.0 }],
            streaks: vec![Streak { tail: [-1000.0, 700.0, 300.0], head: [-1000.0, 300.0, 300.0], alpha: 1.0 }],
        })
        .unwrap();
    let wet = clear(&mut stage, &state);
    assert!(added(&wet) > 10, "rain does not cover: {}", added(&wet));
    // Light over nothing: what covers has colour.
    assert!(wet.iter().zip(&bare).filter(|(w, b)| b[3] == 0 && w[3] > 8).all(|(w, _)| w[2] > 0));
    stage.set_rain(Rain::default()).unwrap();
    assert!(clear(&mut stage, &state) == bare);
}

#[test]
fn fading_goes_to_nothing_and_only_the_final_pass_is_transparent() {
    let mut stage = stage();
    let faded = clear(&mut stage, &StageState { fade: 1.0, ..state() });
    assert!(faded.iter().all(|p| *p == [0; 4]));
    let half = clear(&mut stage, &StageState { fade: 0.5, ..state() });
    assert!(at(&half, W / 2, H / 2)[3].abs_diff(128) <= 1);
    let state = StageState { transparent: true, ..state() };
    assert!(stage.render_pass(&state, Pass::Scene).is_err());
}

#[test]
fn next_to_no_coverage_has_next_to_no_colour() {
    let mut stage = stage();
    let state = state();
    let bare = clear(&mut stage, &state);
    // White at one step of alpha, off the window: what a faint shadow's rounding leaves.
    stage
        .set_lifts(vec![Lift {
            rgba: [1, 1, 1, 1].repeat(800 * 600),
            origin: [2080, 600],
            size: [800, 600],
            border_box: [2080.0, 600.0, 2880.0, 1200.0],
            height: 700.0,
        }])
        .unwrap();
    let pixels = clear(&mut stage, &state);
    let faint: Vec<_> = bare.iter().zip(&pixels).filter(|(b, p)| b[3] == 0 && p[3] > 0).map(|(_, p)| p).collect();
    assert!(faint.len() > 50, "{} faint pixels", faint.len());
    // A player that ignores alpha shows the colour alone.
    assert!(faint.iter().all(|p| p[3] <= 2 && p[..3].iter().all(|&c| c <= 64)), "{:?}", faint.iter().max());
}
