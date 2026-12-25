//! Unified waveform engine for digital (VCD, FST) and analog (ngspice `.raw`, CSV) results.
//!
//! Raw samples never leave this crate. [`WaveformStore`] parses files once, keeps them in memory
//! until they change, and answers queries for the visible range with at most `max_buckets` items per
//! signal: transitions with busy stretches merged, or lossless minimum/maximum envelopes.
//!
//! - `digital`: reads VCD and FST.
//! - `spice`, `csv`: read analog results into `columns`.
//! - `trace`: downsampling.
//! - `overlay`: the same signal of several files in one diagram.
//! - `bode`: gain and phase margins of frequency responses.
//! - `discover`: finds waveform files.

mod bode;
mod columns;
mod cosim;
mod csv;
mod demo;
mod digital;
mod discover;
mod document;
mod overlay;
mod spice;
mod store;
mod trace;
mod units;

pub use bode::bode_markers;
pub use discover::discover_waveforms;
pub use store::WaveformStore;

#[cfg(test)]
mod overlay_tests;
#[cfg(test)]
mod tests;
