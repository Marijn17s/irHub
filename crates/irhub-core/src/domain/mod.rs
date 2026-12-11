pub mod process;
pub mod profile;
pub mod program;
pub mod settings;
pub mod sim;

pub use process::{ProcessInfo, ProcessSnapshot, Tracked};
pub use profile::{ProfileNameError, same_profile_name, validate_profile_name};
pub use program::{Program, ProgramId, WindowBehaviour};
pub use settings::{DEFAULT_PROFILE_NAME, Settings};

/// Runtime state of a managed app
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunState {
    Stopped,
    Starting,
    Running,
    Stopping,
    NotFound,
    Failed(String),
}

impl RunState {
    pub fn is_busy(&self) -> bool {
        matches!(self, RunState::Starting | RunState::Stopping)
    }
}

impl std::fmt::Display for RunState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunState::Stopped => f.write_str("Stopped"),
            RunState::Starting => f.write_str("Starting"),
            RunState::Running => f.write_str("Running"),
            RunState::Stopping => f.write_str("Stopping"),
            RunState::NotFound => f.write_str("NotFound"),
            RunState::Failed(reason) => write!(f, "Failed ({reason})"),
        }
    }
}
