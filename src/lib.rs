//! Soft Keys. See SPEC.md for what it does and AGENTS.md for where things are.

// Used by the app and by `lab`, the tool that makes the sound packs.
pub mod decode;
pub mod keys;
pub mod mechvibes;
pub mod mixer;
pub mod pack;
pub mod slicer;
pub mod ui;

mod engine;
mod library;
mod output;
mod sensor;
mod simulate;
mod strike;
mod sys;
mod tap;
pub mod voicing;
