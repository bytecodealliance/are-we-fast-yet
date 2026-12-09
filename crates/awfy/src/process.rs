//! Running child processes behind a trait, so `awfy run` and `awfy micro` can
//! be tested with fakes in place of `sightglass-cli` and valgrind.

use anyhow::{Context, Result};
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitStatus;

/// One process to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Command {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub(crate) struct Exit {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

impl Exit {
    /// Did the process exit successfully?
    pub fn success(&self) -> bool {
        self.status.success()
    }

    /// How it exited, to print: e.g. `exit status: 1`, or `signal: 9
    /// (SIGKILL)`.
    pub fn status_message(&self) -> String {
        self.status.to_string()
    }
}

/// An `ExitStatus` for a process that exited with `code`, for fakes.
#[cfg(test)]
pub(crate) fn exit_code(code: i32) -> ExitStatus {
    use std::os::unix::process::ExitStatusExt;
    ExitStatus::from_raw(code << 8)
}

pub(crate) trait Runner: Sync {
    fn run(&self, command: &Command) -> Result<Exit>;
}

/// Runs real processes, with stdin closed and stdout and stderr captured.
pub(crate) struct ProcessRunner;

impl Runner for ProcessRunner {
    fn run(&self, command: &Command) -> Result<Exit> {
        let output = std::process::Command::new(&command.program)
            .args(&command.args)
            .current_dir(&command.cwd)
            .envs(command.env.iter().map(|(k, v)| (k, v)))
            .stdin(std::process::Stdio::null())
            .output()
            .with_context(|| format!("spawning {}", command.program.display()))?;
        Ok(Exit {
            status: output.status,
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}
