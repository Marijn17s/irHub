//! irHub core: domain model, persistence and the engine that manages apps
//! This crate performs no OS-specific calls and knows nothing about the UI. The OS is reached through [`ports::Platform`] and telemetry through [`ports::SimLink`]

pub mod app_handling;
pub mod detect;
pub mod domain;
pub mod engine;
pub mod import;
pub mod ports;
pub mod store;

pub use engine::{AppView, Command, EngineHandle, Event, Level, Notice, Timing, ViewState};
pub use store::Store;
