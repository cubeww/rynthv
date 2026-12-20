//! Native voice preparation, neural synthesis, render scheduling and audio output.
pub mod audio;
pub mod duration_models;
pub mod effects;
pub mod engine;
pub mod execution;
pub mod inference;
pub mod japanese_kanji;
pub mod jsm;
pub mod instrumental;
mod mixing_options;
pub mod ornament;
pub mod plan;
#[cfg(feature = "synth-profile")]
pub mod profiling;
pub mod r1_std;
pub mod r2_std;
pub mod render_cache;
pub mod rendered;
pub mod runtime;
pub mod score;
pub mod settings;
pub mod stages;
pub mod voice;
