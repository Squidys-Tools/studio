use film::Film;
use std::collections::BTreeMap;

// Every sound-design knob the mixer and smart controls can touch. Film params override
// these defaults; explicit sound overrides override both.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SoundParam {
    pub label: &'static str,
    pub value: f64,
    pub min: f64,
    pub max: f64,
    pub step: Option<f64>,
    pub unit: Option<&'static str>,
}

impl SoundParam {
    pub const fn with_label(mut self, label: &'static str) -> Self {
        self.label = label;
        self
    }
}

const fn db(value: f64) -> SoundParam {
    SoundParam {
        label: "",
        value,
        min: -60.0,
        max: 6.0,
        step: Some(0.1),
        unit: Some("dB"),
    }
}
const fn plain(
    value: f64,
    min: f64,
    max: f64,
    step: f64,
    unit: Option<&'static str>,
) -> SoundParam {
    SoundParam {
        label: "",
        value,
        min,
        max,
        step: Some(step),
        unit,
    }
}

pub const SOUND_PARAM_LIST: &[(&str, SoundParam)] = &[
    (
        "pullPitch",
        plain(55.0, 27.5, 110.0, 0.1, Some("Hz")).with_label("Pull pitch"),
    ),
    (
        "pullDetune",
        plain(5.0, 0.0, 25.0, 0.1, Some("ct")).with_label("Pull detune"),
    ),
    (
        "pullOctave",
        plain(0.6, 0.0, 1.0, 0.01, None).with_label("Pull octave"),
    ),
    (
        "pullSub",
        plain(0.6, 0.0, 1.0, 0.01, None).with_label("Pull sub"),
    ),
    (
        "pullCutoff",
        plain(450.0, 100.0, 4000.0, 1.0, Some("Hz")).with_label("Pull cutoff"),
    ),
    (
        "pullResonance",
        plain(2.5, 0.2, 12.0, 0.1, None).with_label("Pull resonance"),
    ),
    (
        "pullAir",
        plain(400.0, 100.0, 2000.0, 1.0, Some("Hz")).with_label("Pull air"),
    ),
    (
        "swellPitch",
        plain(55.0, 27.5, 110.0, 0.1, Some("Hz")).with_label("Swell pitch"),
    ),
    (
        "swellDetune",
        plain(6.0, 0.0, 25.0, 0.1, Some("ct")).with_label("Swell detune"),
    ),
    (
        "swellCutoff",
        plain(800.0, 150.0, 4000.0, 1.0, Some("Hz")).with_label("Swell cutoff"),
    ),
    (
        "roomCutoff",
        plain(320.0, 80.0, 1200.0, 1.0, Some("Hz")).with_label("Room cutoff"),
    ),
    ("ticksLevel", db(-7.5).with_label("Ticks level")),
    (
        "ticksPan",
        plain(0.0, -1.0, 1.0, 0.01, None).with_label("Ticks pan"),
    ),
    (
        "ticksSend",
        plain(0.7, 0.0, 1.0, 0.01, None).with_label("Ticks send"),
    ),
    ("keysLevel", db(-8.0).with_label("Keys level")),
    (
        "keysPan",
        plain(0.0, -1.0, 1.0, 0.01, None).with_label("Keys pan"),
    ),
    (
        "keysSend",
        plain(0.8, 0.0, 1.0, 0.01, None).with_label("Keys send"),
    ),
    ("inkLevel", db(-6.0).with_label("Ink level")),
    (
        "inkPan",
        plain(0.0, -1.0, 1.0, 0.01, None).with_label("Ink pan"),
    ),
    (
        "inkSend",
        plain(0.85, 0.0, 1.0, 0.01, None).with_label("Ink send"),
    ),
    ("pullLevel", db(-17.0).with_label("Pull level")),
    (
        "pullPan",
        plain(0.0, -1.0, 1.0, 0.01, None).with_label("Pull pan"),
    ),
    (
        "pullSend",
        plain(0.45, 0.0, 1.0, 0.01, None).with_label("Pull send"),
    ),
    ("swellLevel", db(-13.0).with_label("Swell level")),
    (
        "swellPan",
        plain(0.0, -1.0, 1.0, 0.01, None).with_label("Swell pan"),
    ),
    (
        "swellSend",
        plain(1.0, 0.0, 1.0, 0.01, None).with_label("Swell send"),
    ),
    ("roomLevel", db(-16.0).with_label("Room level")),
    (
        "roomPan",
        plain(0.0, -1.0, 1.0, 0.01, None).with_label("Room pan"),
    ),
    (
        "roomSend",
        plain(0.0, 0.0, 1.0, 0.01, None).with_label("Room send"),
    ),
    ("reverbLevel", db(-2.5).with_label("Reverb level")),
    (
        "reverbPan",
        plain(0.0, -1.0, 1.0, 0.01, None).with_label("Reverb pan"),
    ),
    (
        "masterGain",
        plain(11.8, -12.0, 24.0, 0.1, Some("dB")).with_label("Master gain"),
    ),
];

pub fn sound_param_defaults() -> BTreeMap<String, f64> {
    SOUND_PARAM_LIST
        .iter()
        .map(|(k, p)| ((*k).to_string(), p.value))
        .collect()
}

pub fn sound_param(key: &str) -> Option<SoundParam> {
    SOUND_PARAM_LIST
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, p)| *p)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VoicedStem {
    Ticks,
    Keys,
    Ink,
    Pull,
    Swell,
    Room,
}

pub const VOICED_STEMS: [VoicedStem; 6] = [
    VoicedStem::Ticks,
    VoicedStem::Keys,
    VoicedStem::Ink,
    VoicedStem::Pull,
    VoicedStem::Swell,
    VoicedStem::Room,
];

impl VoicedStem {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ticks => "ticks",
            Self::Keys => "keys",
            Self::Ink => "ink",
            Self::Pull => "pull",
            Self::Swell => "swell",
            Self::Room => "room",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "ticks" => Self::Ticks,
            "keys" => Self::Keys,
            "ink" => Self::Ink,
            "pull" => Self::Pull,
            "swell" => Self::Swell,
            "room" => Self::Room,
            _ => return None,
        })
    }
}

fn mixer_key(key: &str, suffix: &str, include_reverb: bool) -> bool {
    let Some(stem) = key.strip_suffix(suffix) else {
        return false;
    };
    VoicedStem::parse(stem).is_some() || (include_reverb && stem == "reverb")
}

/// Level, pan and send apply to live nodes instantly; everything else only shows after a re-render.
pub fn mixer_param(key: &str) -> bool {
    key == "masterGain"
        || mixer_key(key, "Level", true)
        || mixer_key(key, "Pan", true)
        || mixer_key(key, "Send", false)
}

pub fn stem_dependencies(stem: VoicedStem) -> &'static [&'static str] {
    match stem {
        VoicedStem::Ticks | VoicedStem::Keys | VoicedStem::Ink => &[],
        VoicedStem::Pull => &[
            "pullPitch",
            "pullDetune",
            "pullOctave",
            "pullSub",
            "pullCutoff",
            "pullResonance",
            "pullAir",
        ],
        VoicedStem::Swell => &["swellPitch", "swellDetune", "swellCutoff"],
        VoicedStem::Room => &["roomCutoff"],
    }
}

/// True when the param feeds the convolution's input: a send or a sending stem's level.
pub fn reverb_input_param(key: &str) -> bool {
    mixer_key(key, "Level", false) || mixer_key(key, "Send", false)
}

/// True when the param feeds the dry sum at the master input: a fader or a pan.
pub fn dry_sum_param(key: &str) -> bool {
    mixer_key(key, "Level", false) || mixer_key(key, "Pan", false)
}

/// Film params resolved with the sound defaults underneath, then every override on top.
/// Unknown sound keys are carried in the map, as in TS, but never read by synthesis.
pub fn resolve_sound_params(
    film: &Film,
    overrides: &BTreeMap<String, f64>,
) -> BTreeMap<String, f64> {
    let mut out = sound_param_defaults();
    for (key, param) in &film.params {
        out.insert(
            key.clone(),
            overrides.get(key).copied().unwrap_or(param.value),
        );
    }
    for (key, value) in overrides {
        out.insert(key.clone(), *value);
    }
    out
}

pub fn db_to_gain(decibels: f64) -> f64 {
    10.0f64.powf(decibels / 20.0)
}
