//! Child processes of the agents: started without a console window, and ended with everything
//! they started when the guard is dropped (a Job Object on Windows, a process group elsewhere).
//! The only file with `unsafe`.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// How to start a process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnSpec {
    /// The program, as resolved by [`resolve_program`] or a path
    pub program: PathBuf,
    /// Arguments
    pub args: Vec<String>,
    /// Added to the environment of the process
    pub env: BTreeMap<String, String>,
    /// Working folder
    pub cwd: PathBuf,
}

/// A started process and what ends it: dropping the guard ends the process and its descendants.
#[derive(Debug)]
pub struct ChildGuard {
    child: Child,
    #[cfg(windows)]
    _job: Option<job::Job>,
    #[cfg(unix)]
    group: Option<i32>,
}

impl ChildGuard {
    /// The process.
    pub fn child(&mut self) -> &mut Child {
        &mut self.child
    }

    /// The pipe to the process's standard input; once.
    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }

    /// The pipe from the process's standard output; once.
    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    /// The process's id while it runs.
    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }
}

#[cfg(unix)]
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(group) = self.group {
            // SAFETY: `kill` with a negative pid signals the process group made for this child;
            // it reads no memory of ours and a group that is gone only makes it return an error.
            unsafe {
                libc::kill(-group, libc::SIGTERM);
            }
        }
    }
}

/// Starts the process of `spec` with its standard input and output piped and its standard error
/// discarded. Must be called inside a tokio runtime.
pub fn spawn(spec: &SpawnSpec) -> io::Result<ChildGuard> {
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .envs(&spec.env)
        .current_dir(&spec.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        /// No console window for the child.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    cmd.process_group(0);
    let child = cmd.spawn()?;
    #[cfg(windows)]
    {
        let job = job::Job::new_kill_on_close()
            .and_then(|job| match child.raw_handle() {
                Some(handle) => job.assign(handle).map(|()| job),
                None => Err(io::Error::other("the process has no handle")),
            })
            .map_err(|e| tracing::warn!("chan.brain: job.failed err=\"{e}\" note=\"the process tree is not bound\""))
            .ok();
        Ok(ChildGuard { child, _job: job })
    }
    #[cfg(unix)]
    {
        let group = child.id().and_then(|id| i32::try_from(id).ok());
        Ok(ChildGuard { child, group })
    }
}

#[cfg(windows)]
mod job {
    use std::io;
    use std::os::windows::io::RawHandle;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    /// A Job Object that ends every process in it when its last handle is closed.
    #[derive(Debug)]
    pub struct Job(HANDLE);

    // SAFETY: a job handle is a process-wide kernel handle; any thread may use or close it.
    unsafe impl Send for Job {}

    impl Job {
        /// A new job with the kill-on-close limit.
        pub fn new_kill_on_close() -> io::Result<Job> {
            // SAFETY: both arguments of `CreateJobObjectW` may be null (no security attributes,
            // no name); a null result is the failure case and is checked.
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Job(handle);
            // SAFETY: an all-zero JOBOBJECT_EXTENDED_LIMIT_INFORMATION is a valid value.
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: `info` is a live value of the structure the class asks for and the length
            // passed is its size; the handle is a job handle owned by `job`.
            let ok = unsafe {
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&info).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }

        /// Puts the process behind `process` into the job.
        pub fn assign(&self, process: RawHandle) -> io::Result<()> {
            // SAFETY: both handles are live: the job is owned by `self`, the process handle is
            // borrowed from a child that the caller still holds.
            let ok = unsafe { AssignProcessToJobObject(self.0, process as HANDLE) };
            if ok == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: the handle is owned by this value and closed once; closing the last handle
            // of a kill-on-close job ends the processes in it.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// The program `name` as the operating system would start it: the first match on the search
/// path, then in `extra_dirs`. On Windows a script such as `npx` is found as `npx.cmd`.
pub fn resolve_program(name: &str, extra_dirs: &[PathBuf]) -> Option<PathBuf> {
    let direct = Path::new(name);
    if direct.components().count() > 1 {
        return direct.is_file().then(|| direct.to_path_buf());
    }
    if let Ok(found) = which::which(name) {
        return Some(found);
    }
    let mut dirs: Vec<PathBuf> = extra_dirs.to_vec();
    dirs.retain(|d| d.is_dir());
    let joined = std::env::join_paths(dirs).ok()?;
    let cwd = std::env::current_dir().ok()?;
    which::which_in(name, Some(joined), cwd).ok()
}

/// A Node.js version: major, minor, patch.
pub type Version = (u32, u32, u32);

/// The numbers of `v22.19.0` (the leading `v` is optional; missing parts are 0).
pub fn parse_node_version(text: &str) -> Option<Version> {
    let t = text.trim().trim_start_matches('v');
    let mut parts = t.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty());
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    Some((major, minor, patch))
}

/// Whether `found` is at least `min`.
pub fn at_least(found: Version, min: Version) -> bool {
    found >= min
}

/// The version of the Node.js on the search path, when there is one.
pub fn node_version() -> Option<Version> {
    let node = resolve_program("node", &[])?;
    let mut cmd = std::process::Command::new(node);
    cmd.arg("--version").stdin(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().ok()?;
    out.status
        .success()
        .then(|| parse_node_version(&String::from_utf8_lossy(&out.stdout)))
        .flatten()
}

/// Whether the Node.js on the search path is at least `min`.
pub fn node_ok_for(min: Version) -> bool {
    node_version().is_some_and(|v| at_least(v, min))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_version_parse_and_minimum() {
        assert_eq!(parse_node_version("v22.19.0\n"), Some((22, 19, 0)));
        assert_eq!(parse_node_version("22.3"), Some((22, 3, 0)));
        assert_eq!(parse_node_version("v24"), Some((24, 0, 0)));
        assert_eq!(parse_node_version("v20.11.1-nightly"), Some((20, 11, 1)));
        assert_eq!(parse_node_version(""), None);
        assert_eq!(parse_node_version("node"), None);
        assert!(at_least((22, 19, 0), (22, 19, 0)));
        assert!(at_least((24, 0, 0), (22, 19, 0)));
        assert!(!at_least((22, 3, 9), (22, 19, 0)));
        assert!(!at_least((20, 99, 99), (22, 0, 0)));
    }

    #[test]
    fn a_program_is_found_by_name_by_path_or_in_the_extra_folders() {
        let dir = tempfile::tempdir().unwrap();
        let name = if cfg!(windows) { "fake-agent.exe" } else { "fake-agent" };
        let file = dir.path().join(name);
        std::fs::write(&file, b"x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(
            resolve_program("fake-agent", &[dir.path().to_path_buf()]),
            Some(file.clone())
        );
        assert_eq!(resolve_program(file.to_str().unwrap(), &[]), Some(file));
        assert_eq!(resolve_program("fake-agent", &[]), None);
        assert_eq!(
            resolve_program("definitely-not-a-program-here", &[dir.path().to_path_buf()]),
            None
        );
    }

    #[cfg(windows)]
    #[test]
    fn npx_resolves_to_its_cmd_script_and_runs() {
        let Some(npx) = resolve_program("npx", &[]) else {
            eprintln!("npx is not installed here; nothing to check");
            return;
        };
        assert!(
            npx.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("exe")),
            "{}",
            npx.display()
        );
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let spec = SpawnSpec {
                program: npx,
                args: vec!["--version".into()],
                env: BTreeMap::new(),
                cwd: std::env::temp_dir(),
            };
            let mut guard = spawn(&spec).unwrap();
            let status = tokio::time::timeout(std::time::Duration::from_secs(60), guard.child().wait())
                .await
                .expect("npx --version ended")
                .unwrap();
            assert!(status.success());
        });
    }

    #[cfg(windows)]
    fn process_alive(pid: u32) -> bool {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: `OpenProcess` takes plain values; a null result means the process is gone.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        // SAFETY: the handle is the one opened above and `code` is a live u32.
        let ok = unsafe { GetExitCodeProcess(handle, &mut code) };
        // SAFETY: the handle is owned here and closed once.
        unsafe { CloseHandle(handle) };
        ok != 0 && code == 259
    }

    #[cfg(windows)]
    #[test]
    fn job_object_ends_the_whole_process_tree_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("grandchild.pid");
        let script = format!(
            "$p = Start-Process -PassThru -WindowStyle Hidden -FilePath ping -ArgumentList '-n','120','127.0.0.1'; \
             Set-Content -Path '{}' -Value $p.Id; Start-Sleep -Seconds 120",
            pid_file.display()
        );
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let spec = SpawnSpec {
                program: PathBuf::from("powershell.exe"),
                args: vec!["-NoProfile".into(), "-NonInteractive".into(), "-Command".into(), script],
                env: BTreeMap::new(),
                cwd: dir.path().to_path_buf(),
            };
            let guard = spawn(&spec).unwrap();
            let child_pid = guard.id().unwrap();
            let mut grandchild = None;
            for _ in 0..200 {
                if let Some(pid) = std::fs::read_to_string(&pid_file)
                    .ok()
                    .and_then(|t| t.trim().parse::<u32>().ok())
                {
                    grandchild = Some(pid);
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            let grandchild = grandchild.expect("the child started a process of its own");
            assert!(process_alive(child_pid), "child alive before the drop");
            assert!(process_alive(grandchild), "grandchild alive before the drop");
            drop(guard);
            let mut gone = false;
            for _ in 0..100 {
                if !process_alive(grandchild) && !process_alive(child_pid) {
                    gone = true;
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            assert!(gone, "the process tree ended with the guard");
        });
    }
}
