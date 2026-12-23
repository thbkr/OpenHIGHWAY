//! Unified waveform engine for digital (VCD, FST) and analog (ngspice `.raw`, CSV) results.
//!
//! Raw samples never leave this crate. [`WaveformStore`] parses files once, keeps them in memory
//! until they change, and answers queries for the visible range with at most `max_buckets` items per
//! signal: transitions with busy stretches merged, or lossless minimum/maximum envelopes.
//!
//! - `digital`: reads VCD and FST.
//! - `spice`, `csv`: read analog results into `columns`.
//! - `trace`: downsampling.
//! - `discover`: finds waveform files.

mod columns;
mod csv;
mod demo;
mod digital;
mod discover;
mod document;
mod spice;
mod store;
mod trace;
mod units;

pub use discover::discover_waveforms;
pub use store::WaveformStore;

#[cfg(test)]
mod tests;
