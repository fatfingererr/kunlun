//! Starting the processes of an update: the apply step (the new executable run from
//! `.update/helper-<to>/`), the new version once its files are in place, and the previous version
//! after a roll-back. [`Launcher`] is the seam: [`ProcessLauncher`] starts real processes, tests use
//! stand-ins that start nothing, so no window is ever opened by a test.
//!
//! A process is started in the directory given, with no standard input or output, and on its own:
//! in a process group of its own on Unix, so a hang-up of the terminal the App was started from does
//! not reach it, and in a new process group without a console window on Windows. It goes on running
//! when the process that started it ends.
//!
//! The App puts the path of the `.env` it chose into `KUNLUN_ENV_FILE` for itself
//! ([`crate::config::AppConfig::load`]). A process it starts gets the variable as the environment
//! the App was started with held it ([`EnvFileVar`]): without it when it was unset, so that a version
//! started by an update looks up its `.env` next to the executable again, and with the user's value
//! when there was one (a relative path made absolute against the folder the App started in,
//! [`crate::config::user_env_file`]).

use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;

use kunlun_common::config::env::ENV_FILE_VAR;

use crate::config::EnvFileVar;

/// Starts processes.
pub trait Launcher: Send + Sync {
    /// Starts `program` with `args` in the directory `cwd`.
    fn launch(&self, program: &Path, args: &[OsString], cwd: &Path) -> io::Result<Box<dyn Launched>>;
}

/// A process [`Launcher::launch`] started.
pub trait Launched: Send {
    /// Its process ID.
    fn id(&self) -> u32;

    /// How it ended (`exit code 1`), once it has; `None` while it runs.
    fn try_wait(&mut self) -> io::Result<Option<String>>;

    /// Ends it, when it still runs, and waits until it has ended.
    fn kill(&mut self) -> io::Result<()>;
}

/// Starts real processes; `KUNLUN_ENV_FILE` as [`EnvFileVar`] says.
#[derive(Debug, Clone, Default)]
pub struct ProcessLauncher {
    env_file: EnvFileVar,
}

impl ProcessLauncher {
    /// A launcher whose processes get `KUNLUN_ENV_FILE` as `env_file` says: unchanged when the App
    /// left it alone, else as the App's own environment held it before the App set it.
    pub fn new(env_file: EnvFileVar) -> Self {
        Self { env_file }
    }

    /// The command that starts `program`.
    fn command(&self, program: &Path, args: &[OsString], cwd: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match &self.env_file {
            EnvFileVar::Untouched => {}
            EnvFileVar::SetByApp { before: None } => {
                command.env_remove(ENV_FILE_VAR);
            }
            EnvFileVar::SetByApp { before: Some(value) } => {
                command.env(ENV_FILE_VAR, value);
            }
        }
        detach(&mut command);
        command
    }
}

impl Launcher for ProcessLauncher {
    fn launch(&self, program: &Path, args: &[OsString], cwd: &Path) -> io::Result<Box<dyn Launched>> {
        Ok(Box::new(Process(self.command(program, args, cwd).spawn()?)))
    }
}

#[cfg(windows)]
fn detach(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    /// `CREATE_NEW_PROCESS_GROUP`: a Ctrl+C in the console of the starting process does not reach it.
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    /// `CREATE_NO_WINDOW`: a console executable gets no console window; a windowed one is unaffected.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
}

#[cfg(unix)]
fn detach(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(not(any(windows, unix)))]
fn detach(_command: &mut Command) {}

/// A real process.
struct Process(Child);

impl Launched for Process {
    fn id(&self) -> u32 {
        self.0.id()
    }

    fn try_wait(&mut self) -> io::Result<Option<String>> {
        Ok(self.0.try_wait()?.map(|status| status.to_string()))
    }

    fn kill(&mut self) -> io::Result<()> {
        if self.0.try_wait()?.is_none() {
            // It may end on its own between the two calls; waiting below is what matters.
            let _ = self.0.kill();
        }
        self.0.wait().map(|_| ())
    }
}

/// The launcher the App starts processes with: [`ProcessLauncher`] with `env_file`, what the App
/// did to `KUNLUN_ENV_FILE`; in tests one that starts nothing and fails, so a test that forgets its
/// stand-in never opens a window.
pub fn default_launcher(env_file: EnvFileVar) -> Arc<dyn Launcher> {
    #[cfg(not(test))]
    {
        Arc::new(ProcessLauncher::new(env_file))
    }
    #[cfg(test)]
    {
        let _ = env_file;
        Arc::new(tests::Refusing)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use super::*;

    /// Starts nothing.
    pub(crate) struct Refusing;

    impl Launcher for Refusing {
        fn launch(&self, program: &Path, _args: &[OsString], _cwd: &Path) -> io::Result<Box<dyn Launched>> {
            Err(io::Error::other(format!(
                "tests start no process ({})",
                program.display()
            )))
        }
    }

    /// What a stand-in process does.
    pub(crate) type Behaviour = Box<dyn FnMut(&Path, &[OsString], &Path) -> io::Result<Box<dyn Launched>> + Send>;

    /// Records every launch and answers it with a behaviour; starts nothing.
    pub(crate) struct Recording {
        pub(crate) launches: Mutex<Vec<(std::path::PathBuf, Vec<String>, std::path::PathBuf)>>,
        behaviour: Mutex<Behaviour>,
    }

    impl Recording {
        pub(crate) fn new(behaviour: Behaviour) -> Self {
            Self {
                launches: Mutex::new(Vec::new()),
                behaviour: Mutex::new(behaviour),
            }
        }

        /// The launches so far: program, arguments, working directory.
        pub(crate) fn launches(&self) -> Vec<(std::path::PathBuf, Vec<String>, std::path::PathBuf)> {
            self.launches.lock().unwrap().clone()
        }
    }

    impl Launcher for Recording {
        fn launch(&self, program: &Path, args: &[OsString], cwd: &Path) -> io::Result<Box<dyn Launched>> {
            let shown = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
            self.launches
                .lock()
                .unwrap()
                .push((program.to_path_buf(), shown, cwd.to_path_buf()));
            (self.behaviour.lock().unwrap())(program, args, cwd)
        }
    }

    /// A stand-in process: runs until it is killed, or has ended with `exit`.
    pub(crate) struct FakeProcess {
        pub(crate) exit: Option<String>,
        pub(crate) killed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl FakeProcess {
        /// A process that runs until it is killed.
        pub(crate) fn running() -> Self {
            Self {
                exit: None,
                killed: Default::default(),
            }
        }

        /// A process that has ended already.
        pub(crate) fn ended(how: &str) -> Self {
            Self {
                exit: Some(how.to_string()),
                killed: Default::default(),
            }
        }
    }

    impl Launched for FakeProcess {
        fn id(&self) -> u32 {
            4242
        }

        fn try_wait(&mut self) -> io::Result<Option<String>> {
            Ok(self.exit.clone())
        }

        fn kill(&mut self) -> io::Result<()> {
            if self.exit.is_none() {
                self.killed.store(true, std::sync::atomic::Ordering::SeqCst);
                self.exit = Some("killed".to_string());
            }
            Ok(())
        }
    }

    #[test]
    fn the_default_launcher_of_tests_starts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(default_launcher(EnvFileVar::Untouched)
            .launch(&dir.path().join("kunlun-trading-app.exe"), &[], dir.path())
            .is_err());
    }

    /// What the command of `launcher` does to `KUNLUN_ENV_FILE`: `None` when it leaves the inherited
    /// value alone, `Some(None)` when it removes it, `Some(Some(v))` when it sets `v`.
    fn env_file_of(launcher: &ProcessLauncher) -> Option<Option<OsString>> {
        let dir = std::env::temp_dir();
        let command = launcher.command(
            Path::new("kunlun-trading-app"),
            &[OsString::from("--updated-from"), OsString::from("0.0.1")],
            &dir,
        );
        command
            .get_envs()
            .find(|(k, _)| *k == std::ffi::OsStr::new(ENV_FILE_VAR))
            .map(|(_, v)| v.map(OsString::from))
    }

    #[test]
    fn the_helper_and_the_new_version_do_not_inherit_the_env_file_the_app_set() {
        // The App set KUNLUN_ENV_FILE itself: the processes it starts do not get it, so the new
        // version looks up its .env next to the executable again and may save the language there.
        assert_eq!(
            env_file_of(&ProcessLauncher::new(EnvFileVar::SetByApp { before: None })),
            Some(None)
        );
        // The user started the App with it: the processes get the user's value unchanged, also when
        // --env-file made the App put another path there for itself.
        let user = OsString::from("D:\\kunlun profiles\\mine.env");
        assert_eq!(
            env_file_of(&ProcessLauncher::new(EnvFileVar::SetByApp {
                before: Some(user.clone())
            })),
            Some(Some(user))
        );
        // A relative value names the same file from the installation directory the processes start
        // in; an empty one stays empty.
        let start = std::env::temp_dir().join("start folder");
        let relative = crate::config::user_env_file(std::ffi::OsStr::new("profiles/mine.env"), &start);
        assert_eq!(PathBuf::from(&relative), start.join("profiles").join("mine.env"));
        assert_eq!(
            env_file_of(&ProcessLauncher::new(EnvFileVar::SetByApp {
                before: Some(relative.clone())
            })),
            Some(Some(relative))
        );
        let absolute = std::env::temp_dir().join("mine.env").into_os_string();
        assert_eq!(crate::config::user_env_file(&absolute, &start), absolute);
        assert_eq!(
            crate::config::user_env_file(std::ffi::OsStr::new(""), &start),
            OsString::new()
        );
        // A launcher of a process that did not set it (the apply step) leaves it as inherited.
        assert_eq!(env_file_of(&ProcessLauncher::default()), None);
        assert_eq!(env_file_of(&ProcessLauncher::new(EnvFileVar::Untouched)), None);
        // The command keeps its program, arguments and folder.
        let command = ProcessLauncher::new(EnvFileVar::SetByApp { before: None }).command(
            Path::new("x"),
            &[OsString::from("--updated-from")],
            Path::new("."),
        );
        assert_eq!(
            (
                command.get_program(),
                command.get_args().count(),
                command.get_current_dir()
            ),
            (std::ffi::OsStr::new("x"), 1, Some(Path::new(".")))
        );
    }

    /// A real console process without a window: started, seen running, killed, seen ended.
    #[test]
    fn a_started_process_can_be_watched_and_ended() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(windows)]
        let (program, args) = ("ping", ["-n", "30", "127.0.0.1"]);
        #[cfg(not(windows))]
        let (program, args) = ("sleep", ["30", "", ""]);
        let args: Vec<OsString> = args.iter().filter(|a| !a.is_empty()).map(OsString::from).collect();
        let launcher = ProcessLauncher::new(EnvFileVar::SetByApp { before: None });
        let mut child = launcher
            .launch(Path::new(program), &args, dir.path())
            .expect("a console process starts");
        assert!(child.id() > 0);
        assert_eq!(child.try_wait().unwrap(), None, "still running");
        child.kill().unwrap();
        assert!(child.try_wait().unwrap().is_some(), "ended once killed");
        child.kill().unwrap();
    }
}
