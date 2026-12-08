use crate::dsp::Channels;
use crate::params::{VOICED_STEMS, VoicedStem, mixer_param, reverb_input_param, stem_dependencies};
use std::collections::{BTreeMap, BTreeSet};

// Dependency planning for a future interactive engine: which cached artifacts a param edit
// invalidates. The one-shot renderer does not need the cache, but the graph is kept here so
// a UI can reuse dry stems and pay convolution only when the reverb input actually changed.
pub struct RenderState {
    pub stems: BTreeMap<VoicedStem, Channels>,
    pub reverb_input: Channels,
    pub convolved: Channels,
    pub mixed: [Vec<f32>; 2],
    pub master: [Vec<f32>; 2],
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InvalidationPlan {
    pub stems: BTreeSet<VoicedStem>,
    pub reverb_input: bool,
    pub reverb_convolve: bool,
    pub remix: bool,
    pub master: bool,
}

impl InvalidationPlan {
    pub fn all() -> Self {
        Self {
            stems: VOICED_STEMS.into_iter().collect(),
            reverb_input: true,
            reverb_convolve: true,
            remix: true,
            master: true,
        }
    }
}

/// Works out what a param edit invalidates. `audio_probe_before/after` summarize camera
/// and title automation; a changed probe touches only the continuous pull/swell beds.
pub fn plan_invalidation(
    before: Option<(&BTreeMap<String, f64>, u32)>,
    after: &BTreeMap<String, f64>,
    audio_probe_after: u32,
) -> InvalidationPlan {
    let Some((before_params, probe_before)) = before else {
        return InvalidationPlan::all();
    };
    let mut plan = InvalidationPlan::default();
    let mut keys: BTreeSet<&str> = before_params.keys().map(String::as_str).collect();
    keys.extend(after.keys().map(String::as_str));
    let changed: Vec<&str> = keys
        .into_iter()
        .filter(|key| before_params.get(*key) != after.get(*key))
        .collect();
    if probe_before != audio_probe_after {
        plan.stems.insert(VoicedStem::Pull);
        plan.stems.insert(VoicedStem::Swell);
    }
    for key in changed {
        if mixer_param(key) {
            plan.master = true;
            if reverb_input_param(key) {
                plan.reverb_input = true
            }
            if crate::params::dry_sum_param(key) {
                plan.remix = true
            }
        } else {
            for stem in VOICED_STEMS {
                if stem_dependencies(stem).contains(&key) {
                    plan.stems.insert(stem);
                }
            }
        }
    }
    if !plan.stems.is_empty() {
        plan.reverb_input = true;
        plan.remix = true;
    }
    if plan.reverb_input {
        plan.reverb_convolve = true;
    }
    if plan.reverb_convolve {
        plan.remix = true;
    }
    if plan.remix {
        plan.master = true;
    }
    plan
}
