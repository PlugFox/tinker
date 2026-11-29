//! Command errors and their process exit codes.

use std::fmt::{self, Display, Formatter};
use std::process::ExitCode;

#[derive(Debug)]
pub enum Error {
    Usage(String),
    MissingProgram { program: String, hint: String },
    Failed(String),
    Cancelled,
}

impl Error {
    #[must_use]
    pub fn exit(&self) -> Exit {
        match self {
            Self::Usage(_) => Exit::Usage,
            // Mutant (`mutant_program_missing_exit_four`): a missing program exits as a failure.
            Self::MissingProgram { .. } if cfg!(mutant = "mutant_program_missing_exit_four") => {
                Exit::Failure
            }
            Self::MissingProgram { .. } => Exit::MissingProgram,
            Self::Failed(_) | Self::Cancelled => Exit::Failure,
        }
    }
}

impl Display for Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage(message) | Self::Failed(message) => f.write_str(message),
            Self::Cancelled => f.write_str("command cancelled"),
            Self::MissingProgram { program, hint } => {
                write!(f, "missing external program `{program}`: {hint}")
            }
        }
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Success,
    Findings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Exit {
    Success = 0,
    Findings = 1,
    Usage = 2,
    MissingProgram = 3,
    Failure = 4,
}

impl From<Status> for Exit {
    fn from(status: Status) -> Self {
        match status {
            Status::Success => Self::Success,
            // Mutant (`mutant_cli_findings_exit_zero`): report findings as a successful exit.
            Status::Findings if cfg!(mutant = "mutant_cli_findings_exit_zero") => Self::Success,
            Status::Findings => Self::Findings,
        }
    }
}

impl From<Exit> for ExitCode {
    fn from(exit: Exit) -> Self {
        Self::from(exit as u8)
    }
}
