//! From the settings to the process to start: an agent of the player's own, one from the registry
//! (an installed executable, else through `npx`), and the Kimi agent, which is looked for on this
//! computer before the registry's `npx` entry is used.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::config::{AgentSpec, AiEnv};
use super::errors::BrainError;
use super::proc::{self, SpawnSpec, Version};
use super::registry::{self, InstalledAgent, Launch, Registry};

/// The id of the Kimi agent in the registry and in the settings.
pub const KIMI_ID: &str = "kimi-code";
/// The variable that names the Kimi executable.
pub const KIMI_BIN_ENV: &str = "KIMI_BIN";

/// What the resolution asks of the computer it runs on.
pub trait Host {
    /// An environment variable.
    fn env_var(&self, name: &str) -> Option<String>;
    /// A program on the search path.
    fn which(&self, name: &str) -> Option<PathBuf>;
    /// The home folder.
    fn home(&self) -> Option<PathBuf>;
    /// Whether a file exists.
    fn is_file(&self, path: &Path) -> bool;
    /// The version of Node.js on the search path.
    fn node(&self) -> Option<Version>;
}

/// This computer.
pub struct RealHost;

impl Host for RealHost {
    fn env_var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok().filter(|v| !v.is_empty())
    }

    fn which(&self, name: &str) -> Option<PathBuf> {
        proc::resolve_program(name, &[])
    }

    fn home(&self) -> Option<PathBuf> {
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
    }

    fn is_file(&self, path: &Path) -> bool {
        path.is_file()
    }

    fn node(&self) -> Option<Version> {
        proc::node_version()
    }
}

/// Where the Kimi executable was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KimiFound {
    /// The variable named it
    Variable(PathBuf),
    /// It is on the search path
    Path(PathBuf),
    /// It is in the folder the Kimi installer uses
    Home(PathBuf),
}

impl KimiFound {
    /// The executable.
    pub fn path(&self) -> &Path {
        match self {
            KimiFound::Variable(p) | KimiFound::Path(p) | KimiFound::Home(p) => p,
        }
    }
}

/// The Kimi executable: the one `KIMI_BIN` names, else `kimi` on the search path, else the one in
/// `~/.kimi-code/bin`.
pub fn resolve_kimi(host: &dyn Host) -> Option<KimiFound> {
    if let Some(v) = host.env_var(KIMI_BIN_ENV) {
        let p = PathBuf::from(v);
        if host.is_file(&p) {
            return Some(KimiFound::Variable(p));
        }
    }
    if let Some(p) = host.which("kimi") {
        return Some(KimiFound::Path(p));
    }
    let name = if cfg!(windows) { "kimi.exe" } else { "kimi" };
    let p = host.home()?.join(".kimi-code").join("bin").join(name);
    host.is_file(&p).then_some(KimiFound::Home(p))
}

/// What the resolution needs besides the agent.
pub struct Context<'a> {
    /// The computer
    pub host: &'a dyn Host,
    /// The keys
    pub env: &'a AiEnv,
    /// The folder agents were installed to
    pub installed: &'a BTreeMap<String, InstalledAgent>,
    /// The registry
    pub registry: &'a Registry,
    /// The platform key of the registry
    pub platform: &'a str,
    /// A mirror of the npm registry
    pub npm_registry: Option<&'a str>,
    /// The account's working folder
    pub work_dir: &'a Path,
}

fn npx_spec(
    ctx: &Context<'_>,
    package: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    cwd: &Path,
) -> Result<SpawnSpec, BrainError> {
    let Some(npx) = ctx.host.which("npx") else {
        return Err(BrainError::Config("找不到 npx，请安装 Node.js 22 以上".to_string()));
    };
    let mut all = vec!["-y".to_string()];
    if let Some(r) = ctx.npm_registry {
        all.push(format!("--registry={r}"));
    }
    all.push(package.to_string());
    all.extend(args.iter().cloned());
    Ok(SpawnSpec {
        program: npx,
        args: all,
        env: env.clone(),
        cwd: cwd.to_path_buf(),
    })
}

/// The process of the agent `id` set up as `spec`.
pub fn resolve(id: &str, spec: &AgentSpec, ctx: &Context<'_>) -> Result<SpawnSpec, BrainError> {
    match spec {
        AgentSpec::Custom {
            command,
            args,
            env,
            cwd,
        } => {
            let program = ctx
                .host
                .which(command)
                .ok_or_else(|| BrainError::Config(format!("找不到指令：{command}")))?;
            Ok(SpawnSpec {
                program,
                args: args.iter().map(|a| ctx.env.expand(a)).collect(),
                env: env.iter().map(|(k, v)| (k.clone(), ctx.env.expand(v))).collect(),
                cwd: cwd.clone().unwrap_or_else(|| ctx.work_dir.to_path_buf()),
            })
        }
        AgentSpec::Registry => {
            if id == KIMI_ID {
                if let Some(found) = resolve_kimi(ctx.host) {
                    tracing::info!(
                        "chan.brain: kimi.found how={}",
                        match &found {
                            KimiFound::Variable(_) => "variable",
                            KimiFound::Path(_) => "path",
                            KimiFound::Home(_) => "home",
                        }
                    );
                    return Ok(SpawnSpec {
                        program: found.path().to_path_buf(),
                        args: vec!["acp".to_string()],
                        env: BTreeMap::new(),
                        cwd: ctx.work_dir.to_path_buf(),
                    });
                }
            }
            let Some(agent) = ctx.registry.get(id) else {
                return Err(BrainError::Config(format!("登录表里没有这个代理：{id}")));
            };
            match registry::launch_of(agent, ctx.host.node(), ctx.platform, ctx.installed) {
                Launch::Binary(i) => Ok(SpawnSpec {
                    program: i.dir.join(&i.cmd),
                    args: i.args,
                    env: i.env,
                    cwd: ctx.work_dir.to_path_buf(),
                }),
                Launch::Npx { package, args, env } => npx_spec(ctx, &package, &args, &env, ctx.work_dir),
                Launch::No(why) => Err(BrainError::Config(match why {
                    registry::Availability::NeedsNode => {
                        let (a, b, _) = registry::node_min(agent);
                        format!("需要 Node.js {a}.{b} 以上")
                    }
                    registry::Availability::NeedsInstall => "请先在设置里安装这个代理".to_string(),
                    registry::Availability::NoChecksum => "此条目没有校验值，请手动安装".to_string(),
                    _ => "这个代理不支持本机".to_string(),
                })),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::registry::RegistrySource;

    struct Fake {
        env: BTreeMap<&'static str, String>,
        on_path: BTreeMap<&'static str, PathBuf>,
        files: Vec<PathBuf>,
        home: Option<PathBuf>,
        node: Option<Version>,
    }

    impl Host for Fake {
        fn env_var(&self, name: &str) -> Option<String> {
            self.env.get(name).cloned()
        }
        fn which(&self, name: &str) -> Option<PathBuf> {
            self.on_path.get(name).cloned()
        }
        fn home(&self) -> Option<PathBuf> {
            self.home.clone()
        }
        fn is_file(&self, path: &Path) -> bool {
            self.files.iter().any(|f| f == path)
        }
        fn node(&self) -> Option<Version> {
            self.node
        }
    }

    fn fake() -> Fake {
        Fake {
            env: BTreeMap::new(),
            on_path: BTreeMap::new(),
            files: Vec::new(),
            home: Some(PathBuf::from("home")),
            node: None,
        }
    }

    fn home_kimi() -> PathBuf {
        PathBuf::from("home")
            .join(".kimi-code")
            .join("bin")
            .join(if cfg!(windows) { "kimi.exe" } else { "kimi" })
    }

    #[test]
    fn kimi_resolution_prefers_kimi_bin_then_path_then_the_home_bin_then_npx() {
        let mut h = fake();
        assert_eq!(resolve_kimi(&h), None);
        // The home folder's executable.
        h.files.push(home_kimi());
        assert_eq!(resolve_kimi(&h), Some(KimiFound::Home(home_kimi())));
        // On the search path beats the home folder.
        h.on_path.insert("kimi", PathBuf::from("bin/kimi"));
        assert_eq!(resolve_kimi(&h), Some(KimiFound::Path(PathBuf::from("bin/kimi"))));
        // The variable beats both, when it names a file.
        h.env.insert(KIMI_BIN_ENV, "custom/kimi".to_string());
        // A variable that names no file is passed over.
        assert_eq!(resolve_kimi(&h), Some(KimiFound::Path(PathBuf::from("bin/kimi"))));
        h.files.push(PathBuf::from("custom/kimi"));
        assert_eq!(
            resolve_kimi(&h),
            Some(KimiFound::Variable(PathBuf::from("custom/kimi")))
        );

        // As an agent: the executable runs with `acp`; without one the registry's npx entry runs.
        let registry = Registry {
            agents: registry::parse(registry::SNAPSHOT).unwrap().0,
            source: RegistrySource::Snapshot,
        };
        let env = AiEnv::with_process("", |_| None);
        let installed = BTreeMap::new();
        let ctx = |host: &Fake| -> Result<SpawnSpec, BrainError> {
            let c = Context {
                host,
                env: &env,
                installed: &installed,
                registry: &registry,
                platform: "windows-x86_64",
                npm_registry: Some("https://mirror.example/npm"),
                work_dir: Path::new("work"),
            };
            resolve(KIMI_ID, &AgentSpec::Registry, &c)
        };
        let s = ctx(&h).unwrap();
        assert_eq!(s.program, PathBuf::from("custom/kimi"));
        assert_eq!(s.args, ["acp"]);
        assert_eq!(s.cwd, PathBuf::from("work"));
        let mut none = fake();
        none.node = Some((22, 19, 0));
        none.on_path.insert("npx", PathBuf::from("bin/npx.cmd"));
        let s = ctx(&none).unwrap();
        assert_eq!(s.program, PathBuf::from("bin/npx.cmd"));
        assert_eq!(s.args[0], "-y");
        assert_eq!(s.args[1], "--registry=https://mirror.example/npm");
        assert!(s.args[2].starts_with("@moonshot-ai/kimi-code@"));
        assert_eq!(s.args.last().unwrap(), "acp");
        // Node too old: the player is told what is needed.
        none.node = Some((20, 0, 0));
        match ctx(&none) {
            Err(BrainError::Config(m)) => assert!(m.contains("Node.js 22.19"), "{m}"),
            other => panic!("{other:?}"),
        }
        none.node = None;
        assert!(matches!(ctx(&none), Err(BrainError::Config(_))));
    }

    #[test]
    fn a_custom_agent_expands_its_references_and_defaults_to_the_working_folder() {
        let mut h = fake();
        h.on_path.insert("npx", PathBuf::from("bin/npx.cmd"));
        let env = AiEnv::with_process("ANTHROPIC_API_KEY=sk-ant-x\n", |_| None);
        let registry = Registry {
            agents: Vec::new(),
            source: RegistrySource::Snapshot,
        };
        let installed = BTreeMap::new();
        let ctx = Context {
            host: &h,
            env: &env,
            installed: &installed,
            registry: &registry,
            platform: "windows-x86_64",
            npm_registry: None,
            work_dir: Path::new("work"),
        };
        let spec = AgentSpec::Custom {
            command: "npx".into(),
            args: vec!["-y".into(), "claude-agent-acp".into()],
            env: BTreeMap::from([("ANTHROPIC_API_KEY".to_string(), "${env:ANTHROPIC_API_KEY}".to_string())]),
            cwd: None,
        };
        let s = resolve("my-claude", &spec, &ctx).unwrap();
        assert_eq!(s.env["ANTHROPIC_API_KEY"], "sk-ant-x");
        assert_eq!(s.cwd, PathBuf::from("work"));
        let missing = AgentSpec::Custom {
            command: "nope".into(),
            args: vec![],
            env: BTreeMap::new(),
            cwd: Some(PathBuf::from("elsewhere")),
        };
        assert!(matches!(resolve("x", &missing, &ctx), Err(BrainError::Config(_))));
        assert!(matches!(
            resolve("not-in-registry", &AgentSpec::Registry, &ctx),
            Err(BrainError::Config(_))
        ));
    }
}
