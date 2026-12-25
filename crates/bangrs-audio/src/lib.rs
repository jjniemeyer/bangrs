//! Transport-state model: see `CpalEngine::run`.

pub mod command;
pub mod engine;
pub mod error;
pub mod negotiate;
pub mod output;

pub use command::Command;
pub use engine::{
    AudioEngine, CpalDevice, CpalEngine, Device, FakeEngine, REOPEN_ATTEMPTS, STARVED_BAD_SECONDS,
    run_with,
};
pub use error::{AudioError, HandleError};
pub use output::{CpalOutput, FakeOutput, Output, StreamHealth, Volume};

pub use bangrs_core::Event;
