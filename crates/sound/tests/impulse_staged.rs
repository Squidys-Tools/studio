use sound::impulse::{REVERB_SECONDS, impulse_buffer, impulse_decay_seconds};
use sound::params::{VoicedStem, sound_param_defaults};
use sound::staged::plan_invalidation;

fn impulse(seed: u32) -> [Vec<f32>; 2] {
    impulse_buffer(REVERB_SECONDS, seed, 48000)
}

#[test]
fn impulse_is_deterministic_decorrelated_and_clickless() {
    let a = impulse(11);
    let b = impulse(11);
    assert_eq!(a[0][..4096], b[0][..4096]);

    let [left, right] = impulse(11);
    let mut dot = 0.0f64;
    let mut left_energy = 0.0f64;
    let mut right_energy = 0.0f64;
    for i in (0..left.len()).step_by(97) {
        dot += left[i] as f64 * right[i] as f64;
        left_energy += (left[i] as f64).powi(2);
        right_energy += (right[i] as f64).powi(2);
    }
    let correlation = dot / (left_energy * right_energy).sqrt();
    assert!(correlation.abs() < 0.05, "correlation {correlation}");

    let decay = impulse_decay_seconds(&left, 48000, 1e-6);
    assert!(
        decay > REVERB_SECONDS * 0.6 && decay < REVERB_SECONDS * 0.98,
        "decay {decay}"
    );
    assert_eq!(*left.last().unwrap(), 0.0);
    let tail = left[left.len() - 480..]
        .iter()
        .fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(tail < 1e-3);
}

#[test]
fn impulse_energy_decays_monotonically_after_half_a_second() {
    let [left, _] = impulse(11);
    let window = 4800usize;
    let mut previous = f64::INFINITY;
    let mut start = (0.5f64 * 48000.0).round() as usize;
    while start + window <= left.len() {
        let energy: f64 = left[start..start + window]
            .iter()
            .map(|x| (*x as f64).powi(2))
            .sum();
        assert!(
            energy <= previous * 1.0001,
            "energy {energy} after {previous}"
        );
        previous = energy;
        start += window;
    }
}

#[test]
fn staged_invalidation_contract() {
    let params = sound_param_defaults();
    let probe = 7u32;
    let all = plan_invalidation(None, &params, probe);
    assert_eq!(all.stems.len(), 6);
    assert!(all.reverb_convolve && all.master);

    let none = plan_invalidation(Some((&params, probe)), &params, probe);
    assert!(none.stems.is_empty());
    assert!(!none.reverb_convolve && !none.master && !none.remix);

    let moved = plan_invalidation(Some((&params, probe)), &params, probe + 1);
    assert!(moved.stems.contains(&VoicedStem::Pull));
    assert!(moved.stems.contains(&VoicedStem::Swell));
    assert_eq!(moved.stems.len(), 2);
    assert!(moved.reverb_convolve && moved.master);

    let mut after = params.clone();
    after.insert("pullPitch".into(), 65.0);
    let plan = plan_invalidation(Some((&params, probe)), &after, probe);
    assert_eq!(
        plan.stems.iter().copied().collect::<Vec<_>>(),
        vec![VoicedStem::Pull]
    );
    assert!(plan.reverb_convolve && plan.master);

    for (key, value) in [("ticksLevel", -12.0), ("keysSend", 0.2)] {
        let mut after = params.clone();
        after.insert(key.into(), value);
        let plan = plan_invalidation(Some((&params, probe)), &after, probe);
        assert!(plan.stems.is_empty());
        assert!(plan.reverb_convolve && plan.master, "{key}");
    }

    let mut after = params.clone();
    after.insert("ticksPan".into(), -0.5);
    let plan = plan_invalidation(Some((&params, probe)), &after, probe);
    assert!(plan.stems.is_empty());
    assert!(!plan.reverb_convolve);
    assert!(plan.remix && plan.master);

    for (key, value) in [
        ("masterGain", 8.0),
        ("reverbLevel", -6.0),
        ("reverbPan", 0.3),
    ] {
        let mut after = params.clone();
        after.insert(key.into(), value);
        let plan = plan_invalidation(Some((&params, probe)), &after, probe);
        assert!(plan.stems.is_empty());
        assert!(!plan.reverb_convolve);
        assert!(plan.master, "{key}");
    }

    let mut after = params.clone();
    after.insert("roomCutoff".into(), 500.0);
    let plan = plan_invalidation(Some((&params, probe)), &after, probe);
    assert_eq!(
        plan.stems.iter().copied().collect::<Vec<_>>(),
        vec![VoicedStem::Room]
    );
    assert!(plan.reverb_convolve && plan.master);
}
