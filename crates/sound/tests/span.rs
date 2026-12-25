//! A span mixed on its own sounds as that span of the whole film's mix does.

use film::{Anchors, Film};
use sound::{SAMPLE_RATE, render_film_audio, render_film_audio_span, resolve_sound_params};

#[test]
fn a_span_matches_the_same_span_of_the_whole_mix() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/film/inkling.film.json");
    let film = Film::from_json(&std::fs::read_to_string(path).unwrap()).unwrap();
    let params = resolve_sound_params(&film, &Default::default());
    let anchors = Anchors {
        lenient: true,
        ..Anchors::default()
    };
    let full = render_film_audio(&film, &params, &anchors).unwrap();
    let end = film.duration;
    // The start; a span that begins inside the pre-roll; a middle one off the control
    // grid; and the end, far enough in that almost all of the film is skipped.
    for (from, to) in [(0.0, 0.5), (4.0, 5.0), (17.0123, 18.5), (end - 1.0, end)] {
        let span = render_film_audio_span(&film, &params, &anchors, from, to).unwrap();
        let first = (from * SAMPLE_RATE as f64).round() as usize;
        let len = (to * SAMPLE_RATE as f64).round() as usize - first;
        assert_eq!((span.left.len(), span.right.len()), (len, len), "{from}..{to}");
        let worst = span
            .left
            .iter()
            .zip(&full.left[first..])
            .chain(span.right.iter().zip(&full.right[first..]))
            .fold(0.0f32, |worst, (a, b)| worst.max((a - b).abs()));
        // -120 dBFS: rounding in the reverb's FFT, which a span runs at its own size.
        assert!(worst < 1e-6, "{from}..{to}: differs by {worst}");
    }
}
