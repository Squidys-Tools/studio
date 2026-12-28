//! The film core: a film as data, evaluated to a frame state at any time. Pure and
//! deterministic; no rendering, no I/O beyond parsing.

mod adjust;
pub mod cli;
pub mod doc;
pub mod eval;
pub mod expr;
pub mod model;
mod undo;

pub use eval::{
    Anchors, ClickState, Frame, LiftState, ScriptState, check, cues, script_at, state_at, timings,
};
pub use model::{FPS, Film, Problem};
