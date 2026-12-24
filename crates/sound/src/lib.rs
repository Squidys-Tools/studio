//! The sound core: deterministic offline 48 kHz stems, reverb and mastering for a film.
//! Pure arithmetic in, samples out; the Web Audio nodes the TypeScript engine used are
//! modelled here so a render does not depend on a browser.

pub mod automation;
pub mod beds;
pub mod cli;
pub mod compare;
pub mod cues;
pub mod dsp;
pub mod engine;
pub mod impulse;
pub mod loudness;
pub mod measure;
pub mod mixer;
pub mod nodes;
pub mod params;
pub mod prng;
pub mod probe_signals;
pub mod render;
pub mod staged;
pub mod wav;

pub use dsp::SAMPLE_RATE;
pub use params::{VOICED_STEMS, VoicedStem, db_to_gain, resolve_sound_params};
pub use render::{Mix, TAIL_SECONDS, render_film_audio, render_film_audio_span, write_wav};
