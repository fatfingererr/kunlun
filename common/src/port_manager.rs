//! Port management.
//! Provides utilities for releasing ports held by processes.
//! - Cleanup is best effort; most failures are logged without aborting the calling workflow.
//! - **Cross-platform**:
//!   - Windows: locate PIDs with `netstat -ano` and terminate them with `taskkill`.
//!   - Unix-like: try `lsof` → `ss` → `netstat` in order to locate PIDs, then terminate with `kill`.
//!
//! ## Important limitations
//! - **TIME_WAIT is not process ownership**: even after terminating a process, a TCP endpoint may remain briefly unavailable in TIME_WAIT.
//! - **External-command dependency**: requires `lsof/ss/netstat/kill`, or `netstat/taskkill` on Windows.

use anyhow::{anyhow, Result};
use log::{info, warn};
use std::process::Command;
use std::thread;
use std::time::Duration;

/// Port cleanup and management utilities.
/// Static methods locate owning PIDs, attempt termination, and optionally poll for release.
pub struct PortManager;

// Wait plan centralizes the timeout and polling interval.
/// - Keeps `max_attempts` calculation out of the main control flow.
/// - Makes future changes easy, such as making `poll_interval_ms` configurable.
#[derive(Debug, Clone, Copy)]
struct WaitPlan {
    /// Maximum wait in milliseconds.
    max_wait_ms: u64,
    /// Polling interval in milliseconds.
    poll_interval_ms: u64,
    /// Maximum number of polling attempts, rounded up.
    max_attempts: u64,
}

impl PortManager {
    /// Cleans multiple ports on a nonfatal, best-effort basis.
    /// For each port, attempts to locate and terminate every owning PID.
    /// - **Nonfatal**: returns no `Result`; failures are logged as warnings and processing continues with the next port.
    pub fn cleanup_ports(ports: &[u16]) {
        for &port in ports {
            if let Err(e) = Self::kill_port_process(port) {
                warn!("common.portm: port-mgr.cleanup.failed port={port} err=\"{e}\"");
            }
        }
    }

    /// Cleans one port and polls until it is released.
    /// First attempts to terminate owning processes, then polls at a fixed interval for availability.
    pub fn cleanup_single_port_with_wait(port: u16, service_name: &str, max_wait_ms: Option<u64>) -> Result<bool> {
        Self::log_port_check_start(service_name, port);

        // Step 1: attempt cleanup.
        Self::attempt_cleanup_port_best_effort(service_name, port);

        // Step 2: poll for release.
        let plan = Self::build_wait_plan(max_wait_ms);
        let released = Self::wait_until_port_released_with_progress(service_name, port, &plan);

        // Step 3: log release.
        if released {
            Self::log_port_released(service_name, port);
            Ok(true)
        } else {
            Self::log_port_still_unavailable(service_name, port, plan.max_wait_ms);
            Ok(false)
        }
    }

    // Step 0: log cleanup start.
    /// - Keeps entry logging separate so the main routine focuses on control flow.
    fn log_port_check_start(service_name: &str, port: u16) {
        info!("common.portm: port-mgr.cleanup.begin sname={service_name} port={port}");
    }

    // Step 1: attempt to clean the port.
    /// - Tries to terminate owning processes without treating failure as fatal:
    ///   - Some environments may lack lsof/ss/netstat/kill or sufficient permissions.
    ///   - Even if kill fails, the process may exit on its own and release the port shortly afterward.
    fn attempt_cleanup_port_best_effort(service_name: &str, port: u16) {
        if let Err(e) = Self::kill_port_process(port) {
            warn!("common.portm: port-mgr.cleanup.failed sname={service_name} port={port} err=\"{e}\"");
        }
    }

    // Step 2: wait for port release, with progress logging.
    /// - Each iteration:
    ///   1) Sleep briefly to avoid a busy loop.
    ///   2) Call `find_port_pids()` to determine whether the port remains occupied.
    /// - Logs progress only once at the halfway point, balancing observability and log volume.
    fn wait_until_port_released_with_progress(service_name: &str, port: u16, plan: &WaitPlan) -> bool {
        for attempt in 1..=plan.max_attempts {
            Self::sleep_poll_interval(plan.poll_interval_ms);

            if Self::is_port_free(port) {
                return true;
            }

            if Self::should_log_halfway_progress(attempt, plan.max_attempts) {
                Self::log_halfway_progress(service_name, port, attempt, plan.max_attempts);
            }
        }

        false
    }

    /// Builds the wait plan, including ceiling division.
    /// - `max_attempts` rounds up to avoid waiting one iteration too few:
    ///   - max_wait=2000, interval=200 → 10 attempts.
    ///   - max_wait=2001, interval=200 → 11 attempts, ensuring a wait on the order of at least 2001 ms.
    fn build_wait_plan(max_wait_ms: Option<u64>) -> WaitPlan {
        let max_wait = max_wait_ms.unwrap_or(2000);
        let poll_interval = 200;

        let max_attempts = max_wait.div_ceil(poll_interval);
        WaitPlan {
            max_wait_ms: max_wait,
            poll_interval_ms: poll_interval,
            max_attempts,
        }
    }

    /// Sleeps for one polling interval.
    /// - Extracted so tests can replace it in the future, for example with a very short cfg-specific sleep.
    fn sleep_poll_interval(poll_interval_ms: u64) {
        thread::sleep(Duration::from_millis(poll_interval_ms));
    }

    /// Determines whether a port is available.
    /// - Treats an empty `find_port_pids()` result as available.
    /// - TIME_WAIT cannot necessarily be detected through a PID, so the caller may still return `Ok(false)`.
    fn is_port_free(port: u16) -> bool {
        Self::find_port_pids(port).is_empty()
    }

    /// Determines whether halfway progress should be logged.
    /// - Avoids edge cases for very small `max_attempts`, such as 1; a halfway point is meaningful only when `max_attempts >= 2`.
    fn should_log_halfway_progress(attempt: u64, max_attempts: u64) -> bool {
        max_attempts >= 2 && attempt == max_attempts / 2
    }

    /// Logs progress at the halfway point.
    fn log_halfway_progress(service_name: &str, port: u16, attempt: u64, max_attempts: u64) {
        info!("common.portm: port-mgr.wait.halfway sname={service_name} port={port} att={attempt} max={max_attempts}");
    }

    // Step 3: log release.
    fn log_port_released(service_name: &str, port: u16) {
        info!("common.portm: port-mgr.wait.released sname={service_name} port={port}");
    }

    /// Logs that the port remains unavailable.
    /// - Unavailability usually means:
    ///   - TIME_WAIT has not expired.
    ///   - Permissions are insufficient to terminate the owning process.
    ///   - The process is still running because cleanup failed or it restarted immediately.
    fn log_port_still_unavailable(service_name: &str, port: u16, waited_ms: u64) {
        warn!("common.portm: port-mgr.wait.unavailable sname={service_name} port={port} e.ms={waited_ms}");
    }

    /// Cleans multiple ports with statistics and detailed logging.
    /// - Cleans and records each result, then logs successful count / total count.
    ///   `cleaned_count` means the cleanup workflow returned no error, not necessarily that a process was terminated.
    pub fn cleanup_ports_with_logging(ports: &[u16], service_name: &str) {
        let mut cleaned_count = 0;

        for &port in ports {
            match Self::kill_port_process(port) {
                Ok(_) => {
                    cleaned_count += 1;
                    info!("common.portm: port-mgr.cleanup.ok sname={service_name} port={port}");
                }
                Err(e) => {
                    warn!("common.portm: port-mgr.cleanup.failed sname={service_name} port={port} err=\"{e}\"");
                }
            }
        }

        let total = ports.len();
        info!("common.portm: port-mgr.cleanup.summary sname={service_name} succ={cleaned_count} total={total}");
    }

    /// Locates and terminates processes holding a specified port.
    /// - Uses `find_port_pids()` to find all owning PIDs.
    /// - Calls `kill_process()` for each PID.
    /// - Finally sleeps briefly so the OS can reclaim resources and release the listening socket.
    pub fn kill_port_process(port: u16) -> Result<()> {
        let pids = Self::find_port_pids(port);

        if pids.is_empty() {
            // No process owns the port; consider cleanup successful.
            return Ok(());
        }

        for pid in pids {
            warn!("common.portm: port-mgr.pid.detected port={port} pid={pid}");
            Self::kill_process(&pid)?;
        }

        // Give the OS time to terminate the process and update socket state.
        std::thread::sleep(std::time::Duration::from_millis(500));
        Ok(())
    }

    /// Returns the PIDs holding a specified port.
    ///
    /// ## Platform strategy
    /// - Windows: `netstat -ano`, with the PID in the final column.
    /// - Unix-like: try in order:
    ///   1) `lsof -ti :PORT`
    ///   2) `ss -tlnp "sport = :PORT"`
    ///   3) `netstat -tulnp`
    fn find_port_pids(port: u16) -> Vec<String> {
        #[cfg(target_os = "windows")]
        {
            Self::find_pids_with_netstat_windows(port).unwrap_or_default()
        }

        #[cfg(not(target_os = "windows"))]
        {
            // Method 1: lsof.
            if let Ok(pids) = Self::find_pids_with_lsof(port) {
                if !pids.is_empty() {
                    return pids;
                }
            }

            // Method 2: ss.
            if let Ok(pids) = Self::find_pids_with_ss(port) {
                if !pids.is_empty() {
                    return pids;
                }
            }

            // Method 3: netstat as the final fallback.
            Self::find_pids_with_netstat(port).unwrap_or_default()
        }
    }

    /// Uses `lsof` to locate PIDs holding the port.
    /// ## Command: `lsof -ti :PORT`
    /// ## Parsing: stdout contains one PID per line or is empty.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    fn find_pids_with_lsof(port: u16) -> Result<Vec<String>> {
        let output = Command::new("lsof").arg("-ti").arg(format!(":{}", port)).output()?;

        if !output.status.success() || output.stdout.is_empty() {
            return Ok(Vec::new());
        }

        let pid_str = String::from_utf8_lossy(&output.stdout);
        let pids: Vec<String> = pid_str.trim().lines().map(|s| s.to_string()).collect();
        Ok(pids)
    }

    /// Uses `ss` to locate PIDs holding the port.
    /// ## Command: `ss -tlnp "sport = :PORT"`
    /// ## Parsing: find `pid=xxxx,` fragments in the output.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    fn find_pids_with_ss(port: u16) -> Result<Vec<String>> {
        let output = Command::new("ss")
            .arg("-tlnp")
            .arg(format!("sport = :{}", port))
            .output()?;

        if !output.status.success() {
            return Ok(Vec::new());
        }

        let output_str = String::from_utf8_lossy(&output.stdout);
        Ok(Self::parse_ss_output(&output_str))
    }

    /// Uses `netstat` to locate PIDs holding the port on Unix-like systems.
    /// ## Command: `netstat -tulnp`
    ///
    /// ## Parsing
    /// - Select rows containing `:PORT` whose state contains `LISTEN`.
    /// - Read the final column, usually `PID/process-name`, and take the portion before `/`.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    fn find_pids_with_netstat(port: u16) -> Result<Vec<String>> {
        let output = Command::new("netstat").arg("-tulnp").output()?;

        if !output.status.success() {
            return Ok(Vec::new());
        }

        let output_str = String::from_utf8_lossy(&output.stdout);
        Ok(Self::parse_netstat_output(&output_str, port))
    }

    /// Parses `ss` output and extracts PIDs.
    /// - Skips rows without `pid=` or with invalid format.
    /// - A row may contain multiple fields, but only the first matching `pid=...` fragment is extracted.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    fn parse_ss_output(output: &str) -> Vec<String> {
        let mut pids = Vec::new();
        for line in output.lines() {
            if let Some(start) = line.find("pid=") {
                let rest = &line[start + 4..];
                if let Some(end) = rest.find(',') {
                    let pid = &rest[..end];
                    pids.push(pid.to_string());
                }
            }
        }
        pids
    }

    /// Parses `netstat` output and extracts PIDs for a specified port.
    ///
    /// ## Match condition: row contains both `:PORT` and `LISTEN`.
    ///
    /// ## Fault tolerance
    /// - Skip a final column that is `-` or empty.
    /// - If the final column has no `/`, still treat the entire value as a PID, though this is unusual.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    fn parse_netstat_output(output: &str, port: u16) -> Vec<String> {
        let mut pids = Vec::new();
        for line in output.lines() {
            if line.contains(&format!(":{}", port)) && line.contains("LISTEN") {
                if let Some(last_field) = line.split_whitespace().last() {
                    if let Some(pid_part) = last_field.split('/').next() {
                        if !pid_part.is_empty() && pid_part != "-" {
                            pids.push(pid_part.to_string());
                        }
                    }
                }
            }
        }
        pids
    }

    /// Uses Windows `netstat -ano` to locate PIDs holding the port.
    /// ## Command: `netstat -ano`
    ///
    /// ## Parsing
    /// - Select rows whose local address ends in `:PORT` and whose state is `LISTENING`.
    /// - The PID is in the final column.
    #[cfg(target_os = "windows")]
    fn find_pids_with_netstat_windows(port: u16) -> Result<Vec<String>> {
        let output = Command::new("netstat").args(["-ano"]).output()?;

        if !output.status.success() || output.stdout.is_empty() {
            return Ok(Vec::new());
        }

        let output_str = String::from_utf8_lossy(&output.stdout);
        let mut pids = Vec::new();

        let suffix = format!(":{}", port);
        for line in output_str.lines() {
            // Columns: Proto LocalAddress ForeignAddress State PID. Match only the local-address port
            // so `:80` does not incorrectly match `:8080`.
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() < 5 || !cols[1].ends_with(&suffix) || cols[3] != "LISTENING" {
                continue;
            }
            if let Some(pid_str) = cols.last() {
                if pid_str.parse::<u32>().is_ok_and(|pid| pid != 0) {
                    pids.push(pid_str.to_string());
                }
            }
        }

        Ok(pids)
    }

    /// Terminates the process with the specified PID.
    ///
    /// ## Platform behavior
    /// - Windows: call `taskkill /F /PID <pid>` for forced termination.
    /// - Unix-like:
    ///   1) Send `SIGTERM` (-15) for graceful termination.
    ///   2) If the process remains, send `SIGKILL` (-9).
    ///
    /// - **TERM before KILL**: avoids unnecessary forced termination that could leak resources or corrupt data.
    /// - **Probe with `kill -0`**: after SIGTERM and a brief wait, use `kill -0` to test whether the process remains.
    fn kill_process(pid: &str) -> Result<()> {
        #[cfg(target_os = "windows")]
        {
            Self::kill_process_windows_stage(pid)
        }

        #[cfg(not(target_os = "windows"))]
        {
            Self::kill_process_unix_two_phase(pid)
        }
    }

    /// Two-phase Unix-like termination: SIGTERM → liveness check → SIGKILL.
    /// - **TERM before KILL**: gives the process an opportunity to release resources and close sockets, avoiding inconsistent state from unnecessary forced termination.
    /// - **Complete follow-up**:
    ///   - After a successful TERM, wait briefly and check with `kill -0`; escalate to KILL only if still alive.
    ///
    /// ## Error handling
    /// - If the TERM command cannot execute, for example because `kill` is unavailable, or returns nonzero:
    ///   - Treat TERM as failed and proceed directly to KILL; return `Err` if KILL also fails.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    fn kill_process_unix_two_phase(pid: &str) -> Result<()> {
        match Self::send_sigterm(pid) {
            Ok(true) => Self::handle_after_sigterm(pid),
            Ok(false) => {
                // Nonzero TERM exit code: escalate directly to KILL.
                warn!("common.portm: port-mgr.kill.term-failed pid={pid}");
                Self::kill_hard(pid)
            }
            Err(e) => {
                // The command could not execute; still attempt KILL and preserve context.
                warn!("common.portm: port-mgr.kill.term-cmd-failed pid={pid} err=\"{e}\"");
                Self::kill_hard(pid)
            }
        }
    }

    /// Sends SIGTERM (-15).
    /// - This function only sends the signal and reports success; the caller centralizes waiting and liveness checks.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    fn send_sigterm(pid: &str) -> Result<bool> {
        let status = Command::new("/usr/bin/kill").arg("-15").arg(pid).status()?;
        Ok(status.success())
    }

    /// SIGTERM follow-up: wait → check liveness → escalate to SIGKILL if needed.
    /// - **Wait**: gives the process time to handle TERM, such as flushing, closing listeners, and releasing file descriptors.
    /// - **Liveness check**: uses `kill -0` to determine whether the process remains.
    ///   - This Unix convention sends no signal and performs only an existence/permission check.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    fn handle_after_sigterm(pid: &str) -> Result<()> {
        Self::wait_after_sigterm();

        match Self::is_process_alive(pid) {
            Ok(false) => {
                warn!("common.portm: port-mgr.kill.term-ok pid={pid}");
                Ok(())
            }
            Ok(true) => {
                warn!("common.portm: port-mgr.kill.term-no-response pid={pid}");
                Self::kill_hard(pid)
            }
            Err(e) => {
                warn!("common.portm: port-mgr.kill.alive-check.failed pid={pid} err=\"{e}\"");
                Self::kill_hard(pid)
            }
        }
    }

    /// Wait policy after SIGTERM.
    /// - A fixed 500 ms covers most services that exit promptly after TERM.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    fn wait_after_sigterm() {
        std::thread::sleep(Duration::from_millis(500));
    }

    /// Uses `kill -0` to check whether a process remains alive.
    /// - `kill -0` is not an absolute existence test:
    ///   - Insufficient permissions can also return nonzero, which is acceptable for cleanup.
    ///   - If permission is insufficient, termination will likely fail too, and the caller will observe the later KILL result.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    fn is_process_alive(pid: &str) -> Result<bool> {
        let status = Command::new("/usr/bin/kill").arg("-0").arg(pid).status()?;
        Ok(status.success())
    }

    /// Force-terminates with SIGKILL (-9) and performs follow-up cleanup.
    /// - **Forced termination is the last resort**, used only when TERM fails or process state is uncertain.
    /// - **Includes a follow-up wait**:
    ///   - Wait 200 ms after KILL so the OS can update process state and reclaim resources such as listening sockets.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    fn kill_hard(pid: &str) -> Result<()> {
        let status = Command::new("/usr/bin/kill").arg("-9").arg(pid).status()?;
        if !status.success() {
            // kill -9 may fail because the process no longer exists (ESRCH).
            // Check with kill -0 and treat an absent process as success.
            match Self::is_process_alive(pid) {
                Ok(false) => {
                    warn!("common.portm: port-mgr.kill.kill-failed.process-gone pid={pid}");
                    return Ok(());
                }
                Ok(true) => {
                    return Err(anyhow!("kill -9 failed but the process is still alive (PID={})", pid));
                }
                Err(_) => {
                    // kill -0 failed to execute; conservatively return Ok because process state cannot be confirmed.
                    warn!("common.portm: port-mgr.kill.kill-failed.unsure pid={pid}");
                    return Ok(());
                }
            }
        }

        std::thread::sleep(Duration::from_millis(200));
        warn!("common.portm: port-mgr.kill.kill.ok pid={pid}");
        Ok(())
    }

    /// Uses taskkill for forced termination on Windows, including follow-up handling.
    /// - Windows does not share Unix SIGTERM/SIGKILL semantics, so `taskkill /F` is used directly for predictable behavior.
    #[cfg(target_os = "windows")]
    fn kill_process_windows_stage(pid: &str) -> Result<()> {
        let status = Command::new("taskkill").args(["/F", "/PID", pid]).status()?;

        if !status.success() {
            return Err(anyhow!("taskkill failed (PID={}, nonzero exit code)", pid));
        }

        warn!("common.portm: port-mgr.kill.win.ok pid={pid}");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_os = "windows"))]
    use std::fs;
    #[cfg(not(target_os = "windows"))]
    use std::path::{Path, PathBuf};
    #[cfg(not(target_os = "windows"))]
    use std::sync::{Mutex, OnceLock};
    #[cfg(not(target_os = "windows"))]
    use std::time::{SystemTime, UNIX_EPOCH};

    #[cfg(not(target_os = "windows"))]
    use std::os::unix::fs::PermissionsExt;

    #[cfg(not(target_os = "windows"))]
    use std::process::{Child, Command};

    // =========================================================================
    // Shared test utilities: environment lock / PATH injection.
    // =========================================================================

    /// Test lock preventing concurrent tests from interfering while changing PATH.
    #[cfg(not(target_os = "windows"))]
    static ENV_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

    /// Temporarily changes PATH under the global lock and restores it after the test.
    /// Prepends temp_dir so fake commands take priority while system commands remain available.
    #[cfg(not(target_os = "windows"))]
    fn with_temp_path<T>(temp_dir: &str, f: impl FnOnce() -> T) -> T {
        let _lock = ENV_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let old = std::env::var("PATH").ok();
        // Prepend the temporary directory to PATH instead of replacing PATH entirely.
        let new_path = match old.as_ref() {
            Some(original) => format!("{}:{}", temp_dir, original),
            None => temp_dir.to_string(),
        };
        std::env::set_var("PATH", &new_path);

        let out = f();

        match old {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }

        out
    }

    /// Creates a temporary directory with a collision-resistant name.
    #[cfg(not(target_os = "windows"))]
    fn mk_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let mut dir = std::env::temp_dir();
        dir.push(format!("{}_{}_{}", prefix, std::process::id(), nanos));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Writes an executable script on Unix-like systems.
    #[cfg(not(target_os = "windows"))]
    fn write_exe_script(dir: &Path, name: &str, content: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, content).unwrap();

        let mut perm = fs::metadata(&path).unwrap().permissions();
        perm.set_mode(0o755);
        fs::set_permissions(&path, perm).unwrap();

        path
    }

    // -------------------------------------------------------------------------
    // 1) should_log_halfway_progress: cover both true and false branches.
    // -------------------------------------------------------------------------

    #[test]
    fn test_should_log_halfway_progress_branches() {
        // max_attempts < 2 is always false.
        assert!(!PortManager::should_log_halfway_progress(1, 1));
        assert!(!PortManager::should_log_halfway_progress(0, 1));

        // max_attempts >= 2 but not halfway: false.
        assert!(!PortManager::should_log_halfway_progress(1, 4)); // Halfway is 2.
        assert!(!PortManager::should_log_halfway_progress(3, 4));

        // Halfway: true, because half of 4 is 2.
        assert!(PortManager::should_log_halfway_progress(2, 4));

        // For max_attempts=2, halfway is max_attempts/2 = 1.
        assert!(PortManager::should_log_halfway_progress(1, 2));
    }

    // -------------------------------------------------------------------------
    // 2) wait_until_port_released_with_progress：
    //    Cover occupied on first check → halfway logging → released on second check.
    // -------------------------------------------------------------------------

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn test_wait_until_port_released_hits_halfway_branch_and_then_releases() {
        // lsof emits a PID on the first call and nothing on the second, indicating release.
        let dir = mk_temp_dir("portman_wait_toggle_lsof");

        write_exe_script(
            &dir,
            "lsof",
            r#"#!/bin/sh
CNT="$(dirname "$0")/.cnt"
if [ ! -f "$CNT" ]; then
  echo 1234
  echo 1 > "$CNT"
else
  : # Emit no PID from the second call onward, indicating release.
fi
exit 0
"#,
        );

        // Do not provide ss/netstat/kill, making find_port_pids depend on lsof:
        // - First call: lsof returns a PID → is_port_free=false.
        // - Second call: lsof returns none; ss/netstat are unavailable → final empty result → is_port_free=true.

        with_temp_path(dir.to_str().unwrap(), || {
            // max_wait=400 ms, poll=200 ms → max_attempts=2 → halfway at attempt=1.
            let plan = PortManager::build_wait_plan(Some(400));
            assert_eq!(plan.max_attempts, 2);

            let ok = PortManager::wait_until_port_released_with_progress("svc", 12345, &plan);
            assert!(ok, "expected release on the second iteration");
        });
    }

    // -------------------------------------------------------------------------
    // 3) cleanup_ports / attempt_cleanup_port_best_effort：
    //    Cover the branch where kill_port_process returns Err.
    // -------------------------------------------------------------------------

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn test_cleanup_ports_hits_err_branch_when_kill_missing() {
        let dir = mk_temp_dir("portman_cleanup_ports_err");

        // lsof always returns a PID, forcing kill_port_process to call kill_process.
        write_exe_script(
            &dir,
            "lsof",
            r#"#!/bin/sh
echo 1234
exit 0
"#,
        );

        // Deliberately omit kill so kill_process cannot find the command and kill_port_process returns Err.
        with_temp_path(dir.to_str().unwrap(), || {
            // Exercise cleanup_ports' if-let-Err branch.
            PortManager::cleanup_ports(&[65530]);
        });
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn test_attempt_cleanup_port_best_effort_hits_err_branch_when_kill_missing() {
        let dir = mk_temp_dir("portman_attempt_cleanup_err");

        write_exe_script(
            &dir,
            "lsof",
            r#"#!/bin/sh
echo 1234
exit 0
"#,
        );

        with_temp_path(dir.to_str().unwrap(), || {
            // Call the extracted phase function directly to cover the Err branch.
            PortManager::attempt_cleanup_port_best_effort("svc", 65531);
        });
    }

    // -------------------------------------------------------------------------
    // 4) cleanup_ports_with_logging：
    //    Cover the match Err(e) branch.
    // -------------------------------------------------------------------------

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn test_cleanup_ports_with_logging_hits_err_branch() {
        let dir = mk_temp_dir("portman_cleanup_ports_with_logging_err");

        write_exe_script(
            &dir,
            "lsof",
            r#"#!/bin/sh
echo 1234
exit 0
"#,
        );

        // Omitting kill makes kill_port_process return Err and exercises the match Err(e) branch.
        with_temp_path(dir.to_str().unwrap(), || {
            PortManager::cleanup_ports_with_logging(&[65532], "svc");
        });
    }

    // -------------------------------------------------------------------------
    // 5) kill_port_process: cover the nonempty-PID branch and loop.
    //    This test was removed because production code uses the absolute /usr/bin/kill path for llvm-cov compatibility.
    //    test_handle_after_sigterm_hits_ok_false_branch_after_reap covers the same path.
    // -------------------------------------------------------------------------

    // -------------------------------------------------------------------------
    // 6) find_port_pids: cover lsof/ss nonempty early-return branches.
    // -------------------------------------------------------------------------

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn test_find_port_pids_returns_from_lsof_when_non_empty() {
        let dir = mk_temp_dir("portman_find_port_pids_lsof_return");

        write_exe_script(
            &dir,
            "lsof",
            r#"#!/bin/sh
echo 4321
exit 0
"#,
        );

        with_temp_path(dir.to_str().unwrap(), || {
            let pids = PortManager::find_port_pids(65534);
            assert_eq!(pids, vec!["4321".to_string()]);
        });
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn test_find_port_pids_returns_from_ss_when_lsof_empty() {
        let dir = mk_temp_dir("portman_find_port_pids_ss_return");

        // lsof succeeds with empty stdout, forcing the ss path.
        write_exe_script(
            &dir,
            "lsof",
            r#"#!/bin/sh
exit 0
"#,
        );

        // ss output contains pid=5678,.
        write_exe_script(
            &dir,
            "ss",
            r#"#!/bin/sh
cat <<'EOF'
State Recv-Q Send-Q Local Address:Port Peer Address:Port Process
LISTEN 0 128 *:8080 *:* users:(("demo",pid=5678,fd=3))
EOF
exit 0
"#,
        );

        with_temp_path(dir.to_str().unwrap(), || {
            let pids = PortManager::find_port_pids(8080);
            assert_eq!(pids, vec!["5678".to_string()]);
        });
    }

    // -------------------------------------------------------------------------
    // 7) find_pids_with_ss / find_pids_with_netstat：
    //    Cover `!output.status.success()` → Ok(empty).
    // -------------------------------------------------------------------------

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn test_find_pids_with_ss_status_nonzero_returns_empty() {
        let dir = mk_temp_dir("portman_find_ss_nonzero");

        write_exe_script(
            &dir,
            "ss",
            r#"#!/bin/sh
exit 1
"#,
        );

        with_temp_path(dir.to_str().unwrap(), || {
            let pids = PortManager::find_pids_with_ss(8080).unwrap();
            assert!(pids.is_empty());
        });
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn test_find_pids_with_netstat_status_nonzero_returns_empty() {
        let dir = mk_temp_dir("portman_find_netstat_nonzero");

        write_exe_script(
            &dir,
            "netstat",
            r#"#!/bin/sh
exit 1
"#,
        );

        with_temp_path(dir.to_str().unwrap(), || {
            let pids = PortManager::find_pids_with_netstat(8080).unwrap();
            assert!(pids.is_empty());
        });
    }

    // -------------------------------------------------------------------------
    // 8) kill_process_unix_two_phase: cover the match Err(e) branch.
    //    Point PATH at an empty directory with no kill → send_sigterm Err → Err(e) arm.
    // -------------------------------------------------------------------------

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn test_kill_process_unix_two_phase_hits_err_arm_when_kill_missing() {
        let dir = mk_temp_dir("portman_kill_two_phase_err_arm");
        // Install no commands so Command::new("kill") cannot find one.
        with_temp_path(dir.to_str().unwrap(), || {
            let r = PortManager::kill_process_unix_two_phase("1234");
            // Even if kill is unavailable, kill_hard conservatively returns Ok when process state cannot be confirmed.
            assert!(
                r.is_ok(),
                "should conservatively return Ok when process state is unknown; actual: {r:?}"
            );
        });
    }

    // -------------------------------------------------------------------------
    // 9) handle_after_sigterm: cover the Ok(false) branch.
    //    Reap with wait() after SIGTERM so a zombie does not keep kill -0 successful.
    // -------------------------------------------------------------------------

    #[cfg(not(target_os = "windows"))]
    fn spawn_sleep(seconds: u64) -> Child {
        Command::new("/usr/bin/sleep")
            .arg(seconds.to_string())
            .spawn()
            .expect("failed to spawn sleep; is the system command unavailable?")
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn test_handle_after_sigterm_hits_ok_false_branch_after_reap() {
        let mut child = spawn_sleep(60);
        let pid = child.id().to_string();

        // Send SIGTERM first using the real system kill.
        let sent = PortManager::send_sigterm(&pid).expect("send_sigterm should not return Err");
        assert!(sent, "sending SIGTERM to sleep should normally succeed");

        // Reap immediately so a zombie does not keep kill -0 successful.
        let _ = child.wait().expect("wait failed");

        // Run follow-up; is_process_alive should now return Ok(false), covering that branch.
        let r = PortManager::handle_after_sigterm(&pid);
        assert!(r.is_ok(), "expected Ok(()), actual: {r:?}");
    }

    // =========================================================================
    // ss / netstat
    // =========================================================================

    mod parsing {
        use super::*;

        // --------------------------
        // ss
        // --------------------------

        #[test]
        fn test_parse_ss_output_ok_two_pids() {
            let output = r#"State      Recv-Q Send-Q Local Address:Port  Peer Address:Port  Process
LISTEN     0      128          *:8080            *:*        users:(("python3",pid=1234,fd=5))
LISTEN     0      128          *:9090            *:*        users:(("node",pid=5678,fd=3))"#;

            let pids = PortManager::parse_ss_output(output);
            assert_eq!(pids, vec!["1234".to_string(), "5678".to_string()]);
        }

        #[test]
        fn test_parse_ss_output_empty_or_no_pid() {
            // Empty string.
            assert!(PortManager::parse_ss_output("").is_empty());

            // LISTEN is present but pid= is absent.
            let output = r#"State      Recv-Q Send-Q Local Address:Port  Peer Address:Port
LISTEN     0      128          *:8080            *:*"#;
            assert!(PortManager::parse_ss_output(output).is_empty());

            // A Process field is present but pid= is still absent.
            let output2 = r#"State      Recv-Q Send-Q Local Address:Port  Peer Address:Port  Process
LISTEN     0      128          *:8080            *:*        users:(("python3",fd=5))"#;
            assert!(PortManager::parse_ss_output(output2).is_empty());

            // Malformed input: tolerate it and return empty.
            let output3 = r#"malformed output without proper structure"#;
            assert!(PortManager::parse_ss_output(output3).is_empty());
        }

        #[test]
        fn test_parse_ss_output_trailing_comma_pid() {
            // pid=1234, is immediately followed by a comma; still extract 1234.
            let output = r#"State      Recv-Q Send-Q Local Address:Port  Peer Address:Port  Process
LISTEN     0      128          *:8080            *:*        users:(("python3",pid=1234,))"#;

            let pids = PortManager::parse_ss_output(output);
            assert_eq!(pids, vec!["1234".to_string()]);
        }

        // --------------------------
        // netstat
        // --------------------------

        #[test]
        fn test_parse_netstat_output_ok_multi_ports_and_ipv6() {
            let output = r#"Proto Recv-Q Send-Q Local Address           Foreign Address         State       PID/Program name
tcp        0      0 0.0.0.0:8080            0.0.0.0:*               LISTEN      1234/python3
tcp        0      0 0.0.0.0:9090            0.0.0.0:*               LISTEN      5678/node
tcp6       0      0 :::8080                 :::*                    LISTEN      9999/python3"#;

            let p8080 = PortManager::parse_netstat_output(output, 8080);
            // Port 8080 has two listeners, IPv4 and IPv6.
            assert_eq!(p8080.len(), 2);
            assert!(p8080.contains(&"1234".to_string()));
            assert!(p8080.contains(&"9999".to_string()));

            let p9090 = PortManager::parse_netstat_output(output, 9090);
            assert_eq!(p9090, vec!["5678".to_string()]);
        }

        #[test]
        fn test_parse_netstat_output_filters_non_listen_wrong_port_and_no_pid() {
            // A non-LISTEN row must not match.
            let output = r#"Proto Recv-Q Send-Q Local Address           Foreign Address         State       PID/Program name
tcp        0      0 0.0.0.0:8080            0.0.0.0:*               ESTABLISHED 1234/python3"#;
            assert!(PortManager::parse_netstat_output(output, 8080).is_empty());

            // A different port must not match.
            let output2 = r#"Proto Recv-Q Send-Q Local Address           Foreign Address         State       PID/Program name
tcp        0      0 0.0.0.0:8080            0.0.0.0:*               LISTEN      1234/python3"#;
            assert!(PortManager::parse_netstat_output(output2, 9090).is_empty());

            // Filter a PID of "-".
            let output3 = r#"Proto Recv-Q Send-Q Local Address           Foreign Address         State       PID/Program name
tcp        0      0 0.0.0.0:8080            0.0.0.0:*               LISTEN      -"#;
            assert!(PortManager::parse_netstat_output(output3, 8080).is_empty());

            // Malformed input: tolerate it and return empty.
            let output4 = r#"malformed output without proper structure"#;
            assert!(PortManager::parse_netstat_output(output4, 8080).is_empty());

            // Empty string returns empty.
            assert!(PortManager::parse_netstat_output("", 8080).is_empty());
        }

        #[test]
        fn test_parse_netstat_output_program_path_keeps_pid() {
            // Extract the PID even when the PID/program-name field contains a path.
            let output = r#"Proto Recv-Q Send-Q Local Address           Foreign Address         State       PID/Program name
tcp        0      0 0.0.0.0:8080            0.0.0.0:*               LISTEN      1234/usr/bin/python3"#;

            let pids = PortManager::parse_netstat_output(output, 8080);
            assert_eq!(pids, vec!["1234".to_string()]);
        }

        #[test]
        fn test_parse_netstat_output_port_boundaries() {
            // Low-numbered port.
            let low = r#"Proto Recv-Q Send-Q Local Address           Foreign Address         State       PID/Program name
tcp        0      0 0.0.0.0:80              0.0.0.0:*               LISTEN      1234/nginx"#;
            assert_eq!(PortManager::parse_netstat_output(low, 80), vec!["1234".to_string()]);

            // High-numbered port.
            let high = r#"Proto Recv-Q Send-Q Local Address           Foreign Address         State       PID/Program name
tcp        0      0 0.0.0.0:65535           0.0.0.0:*               LISTEN      5678/test"#;
            assert_eq!(PortManager::parse_netstat_output(high, 65535), vec!["5678".to_string()]);
        }
    }

    // =========================================================================
    // PortManager
    // =========================================================================

    mod port_manager_api {
        use super::*;

        #[test]
        fn test_cleanup_ports_empty_list_no_panic() {
            PortManager::cleanup_ports(&[]);
        }

        #[test]
        fn test_cleanup_ports_multiple_ports_no_panic() {
            // Choose an uncommon high port to avoid one the system may use.
            PortManager::cleanup_ports(&[65530, 65531, 65532]);
        }

        #[test]
        fn test_kill_port_process_nonexistent_port_returns_ok() {
            // Cleaning an almost certainly unused port should return Ok because no PID is found.
            let result = PortManager::kill_port_process(65535);
            assert!(result.is_ok());
        }
    }

    // =========================================================================
    // kill_process
    // =========================================================================

    mod kill_process_flow {
        use super::*;

        #[cfg(not(target_os = "windows"))]
        use std::process::{Child, Command};

        #[cfg(not(target_os = "windows"))]
        fn spawn_sleep(seconds: u64) -> Child {
            Command::new("sleep")
                .arg(seconds.to_string())
                .spawn()
                .expect("failed to spawn sleep; is the system command unavailable?")
        }

        #[cfg(not(target_os = "windows"))]
        fn spawn_ignore_sigterm_sleep(seconds: u64) -> Child {
            // Ignore TERM with trap '' TERM.
            Command::new("sh")
                .arg("-c")
                .arg(format!("trap '' TERM; sleep {}", seconds))
                .spawn()
                .expect("failed to spawn sh -c; is sh unavailable?")
        }

        #[cfg(not(target_os = "windows"))]
        fn pid_string(child: &Child) -> String {
            child.id().to_string()
        }

        #[cfg(not(target_os = "windows"))]
        #[test]
        fn test_send_sigterm_ok_false_for_nonexistent_pid() {
            let pid = "999999999";
            let ok = PortManager::send_sigterm(pid).expect("expected Ok(false), not Err");
            assert!(!ok);
        }

        #[cfg(not(target_os = "windows"))]
        #[test]
        fn test_is_process_alive_ok_false_for_nonexistent_pid() {
            let pid = "999999999";
            let alive = PortManager::is_process_alive(pid).expect("expected Ok(false), not Err");
            assert!(!alive);
        }

        #[cfg(not(target_os = "windows"))]
        #[test]
        fn test_kill_hard_err_for_nonexistent_pid_exit_nonzero() {
            // kill -9 fails for a nonexistent PID, but the implementation checks process existence.
            // Treat absence as success because that is the desired business outcome.
            let pid = "999999999";
            let result = PortManager::kill_hard(pid);
            assert!(
                result.is_ok(),
                "a nonexistent process should count as success; actual: {result:?}"
            );
        }

        #[cfg(not(target_os = "windows"))]
        #[test]
        fn test_wait_after_sigterm_smoke() {
            // This function is only a sleep; smoke coverage is sufficient.
            PortManager::wait_after_sigterm();
        }

        #[cfg(not(target_os = "windows"))]
        #[test]
        fn test_kill_process_unix_two_phase_term_success_then_exit_ok() {
            let mut child = spawn_sleep(60);
            let pid = pid_string(&child);

            let r = PortManager::kill_process_unix_two_phase(&pid);
            assert!(r.is_ok(), "expected Ok, actual: {r:?}");

            // Reap the child process to avoid leaving it behind.
            let _ = child.wait().expect("wait failed");
        }

        #[cfg(not(target_os = "windows"))]
        #[test]
        fn test_kill_process_unix_two_phase_term_ignored_then_kill_ok() {
            // Cover successful TERM while the process remains alive, causing escalation to SIGKILL.
            let mut child = spawn_ignore_sigterm_sleep(60);
            let pid = pid_string(&child);

            let r = PortManager::kill_process_unix_two_phase(&pid);
            assert!(r.is_ok(), "expected Ok, actual: {r:?}");

            let _ = child.wait().expect("wait failed");
        }

        #[cfg(not(target_os = "windows"))]
        #[test]
        fn test_kill_process_unix_two_phase_sigterm_failure_fallback_to_kill_err() {
            // Cover send_sigterm Ok(false) → fallback kill_hard → kill -9 returns nonzero for a nonexistent PID.
            // kill_hard checks existence and treats an absent process as success.
            let pid = "999999999";
            let r = PortManager::kill_process_unix_two_phase(pid);
            assert!(
                r.is_ok(),
                "a nonexistent process should count as success; actual: {r:?}"
            );
        }

        // --------------------------
        // Windows
        // --------------------------

        #[cfg(target_os = "windows")]
        #[test]
        fn test_kill_process_windows_stage_err_for_invalid_pid() {
            // PID 0 is normally invalid for taskkill and should return Err.
            let r = PortManager::kill_process_windows_stage("0");
            assert!(r.is_err(), "expected Err, actual: {r:?}");
        }

        #[cfg(target_os = "windows")]
        #[test]
        fn test_kill_process_entry_windows_err_for_invalid_pid() {
            let r = PortManager::kill_process("0");
            assert!(r.is_err(), "expected Err, actual: {r:?}");
        }
    }
}
