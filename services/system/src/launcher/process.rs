//! Child-process startup and shutdown.
//!
//! - Start with `tokio::process::Command` and only `--config <path>`, inheriting system's stdout
//!   and stderr. `kill_on_drop(true)` ensures children exit when system exits.
//! - On Unix, send SIGTERM and wait for graceful shutdown until the deadline, then kill.
//!   Windows lacks a suitable termination signal for one child process, so kill directly.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use kunlun_common::config::{dotenv_status, ENV_FILE_VAR};
use tokio::process::{Child, Command};
use tracing::{info, warn};

/// Build a child-service command.
///
/// Children inherit the environment of system. When system loaded a dotenv file and
/// `KUNLUN_ENV_FILE` is not set, the child is pointed at the same file by absolute path,
/// so every service resolves `${...}` references from one source.
pub fn build_command(binary: &Path, config: &Path) -> Command {
    let mut cmd = Command::new(binary);
    cmd.arg("--config")
        .arg(config)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    if std::env::var_os(ENV_FILE_VAR).is_none() {
        if let Some(status) = dotenv_status().filter(|s| s.loaded) {
            cmd.env(ENV_FILE_VAR, &status.path);
        }
    }
    cmd
}

/// Start a child service.
pub fn spawn(binary: &Path, config: &Path) -> std::io::Result<Child> {
    build_command(binary, config).spawn()
}

/// Stop a child, requesting graceful exit first and killing it if `grace` expires.
pub async fn terminate(name: &str, child: &mut Child, grace: Duration) {
    if let Ok(Some(status)) = child.try_wait() {
        info!("system.launcher: child.already.exited name={name} status={status}");
        return;
    }
    if request_stop(child) {
        match tokio::time::timeout(grace, child.wait()).await {
            Ok(Ok(status)) => {
                info!("system.launcher: child.stopped name={name} status={status}");
                return;
            }
            Ok(Err(e)) => warn!("system.launcher: child.wait.failed name={name} err=\"{e}\""),
            Err(_) => warn!(
                "system.launcher: child.stop.timeout name={name} ms={}",
                grace.as_millis()
            ),
        }
    }
    if let Err(e) = child.start_kill() {
        warn!("system.launcher: child.kill.failed name={name} err=\"{e}\"");
    }
    match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
        Ok(Ok(status)) => info!("system.launcher: child.killed name={name} status={status}"),
        _ => warn!("system.launcher: child.kill.unconfirmed name={name}"),
    }
}

/// Request graceful shutdown; return whether the signal was sent, or `false` if unsupported.
#[cfg(unix)]
fn request_stop(child: &Child) -> bool {
    let Some(pid) = child.id() else {
        return false;
    };
    // SAFETY: The PID belongs to an unreaped child process, and SIGTERM is a standard signal.
    let rc = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    rc == 0
}

/// Request graceful shutdown; return whether the signal was sent, or `false` if unsupported.
#[cfg(not(unix))]
fn request_stop(_child: &Child) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_passes_config_flag() {
        let cmd = build_command(Path::new("kunlun-reply"), Path::new("configs/dev/reply/reply.toml"));
        let std_cmd = cmd.as_std();
        assert_eq!(std_cmd.get_program(), "kunlun-reply");
        let args: Vec<_> = std_cmd.get_args().map(|a| a.to_string_lossy().to_string()).collect();
        assert_eq!(
            args,
            vec!["--config".to_string(), "configs/dev/reply/reply.toml".to_string()]
        );
    }
}
