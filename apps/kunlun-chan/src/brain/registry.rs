//! The agent registry: the list of agents that speak the agent protocol, read from the network,
//! else from the copy kept on this computer, else from the snapshot that ships with the program.
//! An agent is started through `npx` (Node.js needed) or from a downloaded executable whose
//! checksum was verified.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::proc::{at_least, Version};

/// Where the registry is published.
pub const REGISTRY_URL: &str = "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
/// The registry as it was when the program was built.
pub const SNAPSHOT: &str = include_str!("../../assets/acp-registry-snapshot.json");
/// How long the network may take for the registry.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
/// The largest download accepted for an agent.
pub const MAX_DOWNLOAD: u64 = 400 * 1024 * 1024;
/// The agents offered first.
pub const RECOMMENDED: &[&str] = &[
    "kimi-code",
    "claude-acp",
    "codex-acp",
    "gemini",
    "qwen-code",
    "glm-acp-agent",
    "minimax-code",
];
/// The Node.js an agent started through `npx` needs.
pub const NODE_MIN: Version = (22, 0, 0);
/// The Node.js the Kimi agent needs.
pub const KIMI_NODE_MIN: Version = (22, 19, 0);

/// Where the list came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistrySource {
    /// Just downloaded
    Network,
    /// The copy kept on this computer
    Cache,
    /// The snapshot that ships with the program
    Snapshot,
}

/// A package run through `npx` or `uvx`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PackageDist {
    /// The package with its version
    pub package: String,
    /// Arguments after the package
    #[serde(default)]
    pub args: Vec<String>,
    /// Environment of the process
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// An executable in an archive.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct BinaryDist {
    /// Where the archive is
    pub archive: String,
    /// The executable inside it, as `./name`
    pub cmd: String,
    /// Arguments
    #[serde(default)]
    pub args: Vec<String>,
    /// Environment of the process
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// The archive's SHA-256 in hex; without one the entry is not installed by the program
    #[serde(default)]
    pub sha256: Option<String>,
}

/// The ways an agent is distributed.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Distribution {
    /// Through `npx`
    #[serde(default)]
    pub npx: Option<PackageDist>,
    /// Through `uvx`
    #[serde(default)]
    pub uvx: Option<PackageDist>,
    /// As an executable per platform (`windows-x86_64`, `darwin-aarch64`, ...)
    #[serde(default)]
    pub binary: BTreeMap<String, BinaryDist>,
}

/// One entry of the registry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RegistryAgent {
    /// The id
    pub id: String,
    /// The name
    pub name: String,
    /// The version
    pub version: String,
    /// What it is
    #[serde(default)]
    pub description: String,
    /// Its licence
    #[serde(default)]
    pub license: String,
    /// The icon's address
    #[serde(default)]
    pub icon: Option<String>,
    /// How it is distributed
    pub distribution: Distribution,
}

/// The list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registry {
    /// The entries
    pub agents: Vec<RegistryAgent>,
    /// Where they came from
    pub source: RegistrySource,
}

impl Registry {
    /// The entry with `id`.
    pub fn get(&self, id: &str) -> Option<&RegistryAgent> {
        self.agents.iter().find(|a| a.id == id)
    }
}

/// The registry in `json`: fields it does not know are ignored, an entry that lacks a required
/// one is skipped (and named in the notes).
pub fn parse(json: &str) -> Result<(Vec<RegistryAgent>, Vec<String>), String> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let list = value
        .get("agents")
        .and_then(|a| a.as_array())
        .ok_or_else(|| "no agents list".to_string())?;
    let mut agents = Vec::new();
    let mut notes = Vec::new();
    for (i, entry) in list.iter().enumerate() {
        match serde_json::from_value::<RegistryAgent>(entry.clone()) {
            Ok(a) => agents.push(a),
            Err(e) => {
                let id = entry.get("id").and_then(|v| v.as_str()).unwrap_or("?");
                notes.push(format!("registry.entry.skipped index={i} id={id} err=\"{e}\""));
            }
        }
    }
    Ok((agents, notes))
}

/// The platform key of the registry for this computer.
pub fn current_platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "aarch64",
        _ => "x86_64",
    };
    format!("{os}-{arch}")
}

/// Whether and how an agent can be used here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    /// Its executable is installed
    Installed,
    /// It starts through `npx` and Node.js is new enough
    Ready,
    /// An executable for this computer can be downloaded and verified
    NeedsInstall,
    /// It needs a newer Node.js, or none is installed
    NeedsNode,
    /// An executable exists for this computer but the entry has no checksum
    NoChecksum,
    /// Nothing in the entry runs on this computer
    Unsupported,
}

/// How an agent is started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// An installed executable
    Binary(InstalledAgent),
    /// `npx -y <package> <args>`
    Npx {
        /// The package with its version
        package: String,
        /// Arguments after it
        args: Vec<String>,
        /// Environment
        env: BTreeMap<String, String>,
    },
    /// Cannot be started
    No(Availability),
}

/// An executable the program installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledAgent {
    /// The registry id
    pub id: String,
    /// The version installed
    pub version: String,
    /// The folder it was unpacked to
    pub dir: PathBuf,
    /// The executable inside the folder
    pub cmd: String,
    /// Arguments
    #[serde(default)]
    pub args: Vec<String>,
    /// Environment
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// The Node.js an agent needs.
pub fn node_min(a: &RegistryAgent) -> Version {
    if a.id == "kimi-code" {
        KIMI_NODE_MIN
    } else {
        NODE_MIN
    }
}

/// How `a` is started here: an installed executable first, then `npx`.
pub fn launch_of(
    a: &RegistryAgent,
    node: Option<Version>,
    platform: &str,
    installed: &BTreeMap<String, InstalledAgent>,
) -> Launch {
    if let Some(i) = installed.get(&a.id).filter(|i| i.version == a.version) {
        return Launch::Binary(i.clone());
    }
    if let Some(npx) = &a.distribution.npx {
        if node.is_some_and(|v| at_least(v, node_min(a))) {
            return Launch::Npx {
                package: npx.package.clone(),
                args: npx.args.clone(),
                env: npx.env.clone(),
            };
        }
        if !a.distribution.binary.contains_key(platform) {
            return Launch::No(Availability::NeedsNode);
        }
    }
    match a.distribution.binary.get(platform) {
        Some(b) if b.sha256.as_deref().is_some_and(|s| !s.is_empty()) => Launch::No(Availability::NeedsInstall),
        Some(_) => Launch::No(Availability::NoChecksum),
        None => Launch::No(Availability::Unsupported),
    }
}

/// [`Availability`] of `a` here.
pub fn usable_here(
    a: &RegistryAgent,
    node: Option<Version>,
    platform: &str,
    installed: &BTreeMap<String, InstalledAgent>,
) -> Availability {
    match launch_of(a, node, platform, installed) {
        Launch::Binary(_) => Availability::Installed,
        Launch::Npx { .. } => Availability::Ready,
        Launch::No(why) => why,
    }
}

/// The agents offered first: the recommended ones that can run here, in the order of [`RECOMMENDED`].
pub fn recommended<'a>(
    registry: &'a Registry,
    platform: &str,
    node: Option<Version>,
    installed: &BTreeMap<String, InstalledAgent>,
) -> Vec<&'a RegistryAgent> {
    RECOMMENDED
        .iter()
        .filter_map(|id| registry.get(id))
        .filter(|a| usable_here(a, node, platform, installed) != Availability::Unsupported)
        .collect()
}

/// The registry from `url` within [`FETCH_TIMEOUT`]; `None` on any failure.
async fn fetch(url: &str) -> Option<String> {
    let client = reqwest::Client::builder().timeout(FETCH_TIMEOUT).build().ok()?;
    let resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.text().await.ok()
}

/// The registry: from `url` when `fetch_it` (and the copy kept at `cache_path` is renewed), else
/// from the copy, else from `snapshot`. A source that does not parse is passed over.
pub async fn load_from(url: &str, cache_path: &Path, snapshot: &str, fetch_it: bool) -> Registry {
    if fetch_it {
        if let Some(text) = fetch(url).await {
            if let Ok((agents, _)) = parse(&text) {
                if !agents.is_empty() {
                    if let Some(dir) = cache_path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    if let Err(e) = kunlun_trading_app::model::cache_file::write_replacing(cache_path, &text) {
                        tracing::warn!("chan.brain: registry.cache.failed err=\"{e}\"");
                    }
                    return Registry {
                        agents,
                        source: RegistrySource::Network,
                    };
                }
            }
        }
    }
    if let Ok(text) = std::fs::read_to_string(cache_path) {
        if let Ok((agents, _)) = parse(&text) {
            if !agents.is_empty() {
                return Registry {
                    agents,
                    source: RegistrySource::Cache,
                };
            }
        }
    }
    let agents = parse(snapshot).map(|(a, _)| a).unwrap_or_default();
    Registry {
        agents,
        source: RegistrySource::Snapshot,
    }
}

/// [`load_from`] the published registry.
pub async fn load(cache_path: &Path, snapshot: &str, fetch_it: bool) -> Registry {
    load_from(REGISTRY_URL, cache_path, snapshot, fetch_it).await
}

/// The file that lists what was installed, in the folder agents are installed to.
pub fn installed_file(dest: &Path) -> PathBuf {
    dest.join("installed.json")
}

/// What was installed in `dest`, by id.
pub fn read_installed(dest: &Path) -> BTreeMap<String, InstalledAgent> {
    std::fs::read_to_string(installed_file(dest))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn write_installed(dest: &Path, all: &BTreeMap<String, InstalledAgent>) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(all).map_err(std::io::Error::other)?;
    kunlun_trading_app::model::cache_file::write_replacing(&installed_file(dest), &text)
}

/// A download address the program accepts: HTTPS, or HTTP to this computer.
fn url_allowed(url: &str) -> bool {
    url.starts_with("https://")
        || url.starts_with("http://127.0.0.1:")
        || url.starts_with("http://127.0.0.1/")
        || url.starts_with("http://localhost:")
}

/// Whether `want` (hex) is the SHA-256 of `bytes`.
pub fn sha256_matches(bytes: &[u8], want: &str) -> bool {
    hex::encode(Sha256::digest(bytes)).eq_ignore_ascii_case(want.trim())
}

/// Unpacks a zip or a gzipped tar into `dir`. Entries that would land outside `dir` are refused.
pub fn unpack(archive_name: &str, bytes: &[u8], dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let lower = archive_name.to_ascii_lowercase();
    if lower.ends_with(".zip") {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
        for i in 0..zip.len() {
            let mut file = zip.by_index(i).map_err(|e| e.to_string())?;
            let Some(rel) = file.enclosed_name() else {
                return Err(format!(
                    "unsafe path in the archive: {}",
                    file.name().unwrap_or_default()
                ));
            };
            let target = dir.join(rel);
            if file.is_dir() {
                std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
                continue;
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut data = Vec::new();
            file.read_to_end(&mut data).map_err(|e| e.to_string())?;
            std::fs::write(&target, data).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            if let Some(mode) = file.unix_mode() {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode));
            }
        }
        Ok(())
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        let gz = flate2::read::GzDecoder::new(bytes);
        tar::Archive::new(gz).unpack(dir).map_err(|e| e.to_string())
    } else {
        Err(format!("unknown archive type: {archive_name}"))
    }
}

/// Downloads the executable of `a` for `platform`, checks its checksum, unpacks it to
/// `<dest>/<id>/<version>/` and records it in `<dest>/installed.json`. An entry without a
/// checksum is refused before anything is downloaded. `progress` gets percents.
pub async fn install(
    a: &RegistryAgent,
    platform: &str,
    dest: &Path,
    mut progress: impl FnMut(u8),
) -> Result<InstalledAgent, String> {
    let Some(b) = a.distribution.binary.get(platform) else {
        return Err("no executable for this computer".to_string());
    };
    let Some(want) = b.sha256.as_deref().filter(|s| !s.is_empty()) else {
        return Err("此条目没有校验值，请手动安装".to_string());
    };
    if !url_allowed(&b.archive) {
        return Err("the archive is not at an https address".to_string());
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| e.to_string())?;
    let mut resp = client
        .get(&b.archive)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?;
    let total = resp.content_length();
    if total.is_some_and(|t| t > MAX_DOWNLOAD) {
        return Err("the archive is too big".to_string());
    }
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 > MAX_DOWNLOAD {
            return Err("the archive is too big".to_string());
        }
        if let Some(t) = total.filter(|t| *t > 0) {
            progress((bytes.len() as u64 * 100 / t).min(100) as u8);
        }
    }
    if !sha256_matches(&bytes, want) {
        return Err("校验值不符，已放弃安装".to_string());
    }
    let dir = dest.join(&a.id).join(&a.version);
    if dir.exists() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    let name = b.archive.rsplit('/').next().unwrap_or("");
    unpack(name, &bytes, &dir)?;
    let installed = InstalledAgent {
        id: a.id.clone(),
        version: a.version.clone(),
        dir,
        cmd: b.cmd.trim_start_matches("./").to_string(),
        args: b.args.clone(),
        env: b.env.clone(),
    };
    let mut all = read_installed(dest);
    all.insert(a.id.clone(), installed.clone());
    write_installed(dest, &all).map_err(|e| e.to_string())?;
    progress(100);
    Ok(installed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn agent(json: &str) -> RegistryAgent {
        serde_json::from_str(json).unwrap()
    }

    const NPX_AGENT: &str = r#"{"id":"kimi-code","name":"Kimi Code","version":"2.9.0","distribution":{"npx":{"package":"@x/kimi-code@2.9.0","args":["acp"]}}}"#;

    #[test]
    fn registry_parse_reads_the_snapshot_and_skips_malformed_entries() {
        let (agents, notes) = parse(SNAPSHOT).unwrap();
        assert!(agents.len() > 20, "{}", agents.len());
        assert!(notes.is_empty(), "{notes:?}");
        for id in RECOMMENDED {
            assert!(agents.iter().any(|a| a.id == *id), "{id}");
        }
        let kimi = agents.iter().find(|a| a.id == "kimi-code").unwrap();
        assert_eq!(kimi.distribution.npx.as_ref().unwrap().args, ["acp"]);
        // Unknown fields are ignored; an entry without a name is skipped and named.
        let json = r#"{"version":"9","extra":1,"agents":[
            {"id":"ok","name":"Ok","version":"1","future":true,"distribution":{"npx":{"package":"p@1"}}},
            {"id":"broken","version":"1","distribution":{}},
            {"id":"nodist","name":"N","version":"1"}]}"#;
        let (agents, notes) = parse(json).unwrap();
        assert_eq!(agents.len(), 1);
        assert_eq!(notes.len(), 2);
        assert!(notes.iter().any(|n| n.contains("id=broken")));
        assert!(parse("not json").is_err());
        assert!(parse("{}").is_err());
    }

    #[test]
    fn registry_usable_here_reports_node_and_platform_problems() {
        let none = BTreeMap::new();
        let kimi = agent(NPX_AGENT);
        assert_eq!(
            usable_here(&kimi, Some((22, 19, 0)), "windows-x86_64", &none),
            Availability::Ready
        );
        assert_eq!(
            usable_here(&kimi, Some((22, 3, 0)), "windows-x86_64", &none),
            Availability::NeedsNode
        );
        assert_eq!(
            usable_here(&kimi, None, "windows-x86_64", &none),
            Availability::NeedsNode
        );
        let other = agent(&NPX_AGENT.replace("kimi-code", "codex-acp"));
        assert_eq!(
            usable_here(&other, Some((22, 3, 0)), "windows-x86_64", &none),
            Availability::Ready
        );
        let bin = agent(
            r#"{"id":"b","name":"B","version":"1","distribution":{"binary":{
                "linux-x86_64":{"archive":"https://h/b.tar.gz","cmd":"./b","sha256":"ab"},
                "darwin-aarch64":{"archive":"https://h/b.zip","cmd":"./b"}}}}"#,
        );
        assert_eq!(
            usable_here(&bin, None, "linux-x86_64", &none),
            Availability::NeedsInstall
        );
        assert_eq!(
            usable_here(&bin, None, "darwin-aarch64", &none),
            Availability::NoChecksum
        );
        assert_eq!(
            usable_here(&bin, None, "windows-x86_64", &none),
            Availability::Unsupported
        );
        // Installed, at the registry's version only.
        let mut installed = BTreeMap::new();
        installed.insert(
            "b".to_string(),
            InstalledAgent {
                id: "b".into(),
                version: "1".into(),
                dir: PathBuf::from("x"),
                cmd: "b".into(),
                args: vec![],
                env: BTreeMap::new(),
            },
        );
        assert_eq!(
            usable_here(&bin, None, "linux-x86_64", &installed),
            Availability::Installed
        );
        installed.get_mut("b").unwrap().version = "0".into();
        assert_eq!(
            usable_here(&bin, None, "linux-x86_64", &installed),
            Availability::NeedsInstall
        );
        // Both kinds: npx when Node is fine, the download when it is not.
        let both = agent(
            r#"{"id":"c","name":"C","version":"1","distribution":{"npx":{"package":"c@1"},"binary":{
                "windows-x86_64":{"archive":"https://h/c.zip","cmd":"./c.exe","sha256":"ab"}}}}"#,
        );
        assert_eq!(
            usable_here(&both, Some((22, 0, 0)), "windows-x86_64", &none),
            Availability::Ready
        );
        assert_eq!(
            usable_here(&both, None, "windows-x86_64", &none),
            Availability::NeedsInstall
        );
        // The recommended group leaves out what cannot run here.
        let registry = Registry {
            agents: parse(SNAPSHOT).unwrap().0,
            source: RegistrySource::Snapshot,
        };
        let rec = recommended(&registry, "windows-x86_64", Some((22, 19, 0)), &none);
        assert!(rec.iter().any(|a| a.id == "kimi-code"));
        assert!(rec.iter().all(|a| RECOMMENDED.contains(&a.id.as_str())));
    }

    #[tokio::test]
    async fn the_registry_falls_back_from_the_network_to_the_copy_to_the_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache").join("acp-registry.json");
        // Nothing listens on this port: the snapshot.
        let r = load_from("http://127.0.0.1:9/registry.json", &cache, SNAPSHOT, true).await;
        assert_eq!(r.source, RegistrySource::Snapshot);
        assert!(r.get("kimi-code").is_some());
        // A served registry is used and kept.
        let body = r#"{"version":"1","agents":[{"id":"only","name":"Only","version":"1","distribution":{"npx":{"package":"o@1"}}}]}"#;
        let (port, _server) = serve(vec![("/registry.json".to_string(), body.as_bytes().to_vec())]).await;
        let url = format!("http://127.0.0.1:{port}/registry.json");
        let r = load_from(&url, &cache, SNAPSHOT, true).await;
        assert_eq!(r.source, RegistrySource::Network);
        assert_eq!(r.agents.len(), 1);
        // The network off: the copy.
        let r = load_from("http://127.0.0.1:9/x", &cache, SNAPSHOT, false).await;
        assert_eq!(r.source, RegistrySource::Cache);
        assert_eq!(r.agents[0].id, "only");
        // A damaged copy passes to the snapshot.
        std::fs::write(&cache, "garbage").unwrap();
        assert_eq!(
            load_from("http://127.0.0.1:9/x", &cache, SNAPSHOT, false).await.source,
            RegistrySource::Snapshot
        );
    }

    /// A server of fixed files on this computer; returns its port and keeps serving while the
    /// handle lives.
    async fn serve(files: Vec<(String, Vec<u8>)>) -> (u16, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let files = files.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let body = files.iter().find(|(p, _)| *p == path).map(|(_, b)| b.clone());
                    let reply = match body {
                        Some(b) => {
                            let mut r = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                b.len()
                            )
                            .into_bytes();
                            r.extend_from_slice(&b);
                            r
                        }
                        None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
                    };
                    let _ = sock.write_all(&reply).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        (port, handle)
    }

    fn small_zip() -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut out);
            let opts = zip::write::SimpleFileOptions::default();
            w.start_file("fake.exe", opts).unwrap();
            w.write_all(b"binary").unwrap();
            w.start_file("sub/data.txt", opts).unwrap();
            w.write_all(b"data").unwrap();
            w.finish().unwrap();
        }
        out.into_inner()
    }

    #[tokio::test]
    async fn registry_install_refuses_an_entry_without_a_checksum_and_verifies_sha256() {
        let zip_bytes = small_zip();
        let good = hex::encode(Sha256::digest(&zip_bytes));
        let (port, _server) = serve(vec![("/fake.zip".to_string(), zip_bytes)]).await;
        let make = |sha: Option<&str>| {
            let sha = sha.map(|s| format!(",\"sha256\":\"{s}\"")).unwrap_or_default();
            agent(&format!(
                r#"{{"id":"fake","name":"Fake","version":"1.0","distribution":{{"binary":{{"windows-x86_64":{{"archive":"http://127.0.0.1:{port}/fake.zip","cmd":"./fake.exe","args":["acp"]{sha}}}}}}}}}"#
            ))
        };
        let dest = tempfile::tempdir().unwrap();
        // No checksum: refused, nothing written.
        let err = install(&make(None), "windows-x86_64", dest.path(), |_| {})
            .await
            .unwrap_err();
        assert!(err.contains("校验值"), "{err}");
        assert!(read_installed(dest.path()).is_empty());
        // A wrong checksum: refused, nothing unpacked.
        let wrong = "0".repeat(64);
        let err = install(&make(Some(&wrong)), "windows-x86_64", dest.path(), |_| {})
            .await
            .unwrap_err();
        assert!(err.contains("校验值"), "{err}");
        assert!(!dest.path().join("fake").exists());
        // Another platform: refused.
        assert!(install(&make(Some(&good)), "linux-x86_64", dest.path(), |_| {})
            .await
            .is_err());
        // The right checksum: unpacked and recorded.
        let mut last = 0;
        let done = install(&make(Some(&good)), "windows-x86_64", dest.path(), |p| last = p)
            .await
            .unwrap();
        assert_eq!(last, 100);
        assert_eq!(done.cmd, "fake.exe");
        assert_eq!(done.args, ["acp"]);
        assert_eq!(std::fs::read(done.dir.join("fake.exe")).unwrap(), b"binary");
        assert_eq!(std::fs::read(done.dir.join("sub").join("data.txt")).unwrap(), b"data");
        assert_eq!(read_installed(dest.path())["fake"], done);
        // An archive address that is not https (and not this computer) is refused before any request.
        let mut plain = make(Some(&good));
        plain.distribution.binary.get_mut("windows-x86_64").unwrap().archive = "http://example.org/a.zip".into();
        assert!(install(&plain, "windows-x86_64", dest.path(), |_| {}).await.is_err());
    }

    #[test]
    fn an_archive_cannot_write_outside_its_folder() {
        let mut out = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut out);
            w.start_file("../evil.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            w.write_all(b"x").unwrap();
            w.finish().unwrap();
        }
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("inner");
        assert!(unpack("a.zip", &out.into_inner(), &target).is_err());
        assert!(!dir.path().join("evil.txt").exists());
        assert!(unpack("a.rar", b"", &target).is_err());
    }

    #[test]
    fn the_platform_key_has_the_registrys_shape() {
        let p = current_platform();
        assert!(["windows", "linux", "darwin"].iter().any(|os| p.starts_with(os)), "{p}");
        assert!(p.ends_with("x86_64") || p.ends_with("aarch64"));
    }
}
