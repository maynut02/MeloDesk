//! Comprehensive property-based test suites for MeloDesk's Rust backend.
//!
//! Zero external crates, zero release binary bytes (`#[cfg(test)]` only).
//! Covers historical bugs `B02`..`B51` (plus backend aspects of `B01`/`B06`–`B08`)
//! and formal invariants `AD-01`..`AD-17`, `AP-01`..`AP-24`, `BE-01`..`BE-15`,
//! as well as Wave 2A optimization parity invariants (`A1`, `A2`, `A3`, `A5`,
//! `A6`, `A7`, `B1`, `B2`, `B3`).

pub(crate) mod harness;

mod airplay_proto;
mod audio_dsp;
mod music_lyrics;
mod security_updater;
mod window_taskbar;
