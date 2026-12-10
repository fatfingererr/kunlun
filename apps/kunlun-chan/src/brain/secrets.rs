//! What the filter hides, gathered from the trading App's state and the program's settings: the
//! account, the gateway's address, the password, the keys, the token, and the paths of this
//! computer.

use std::path::{Path, PathBuf};

use kunlun_trading_app::app::TradingApp;

use super::config::AiEnv;
use super::redact::SecretSet;

/// The pieces of a `host:port` address that must not leave: the whole, the host, and the host with
/// each of `ports`.
pub fn address_forms(addr: &str, ports: &[u16]) -> Vec<String> {
    let mut out = vec![addr.trim().to_string()];
    let host = addr
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/');
    let host = match host.rsplit_once(':') {
        Some((h, p)) if p.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => host,
    };
    if !host.is_empty() {
        out.push(host.to_string());
        for p in ports {
            out.push(format!("{host}:{p}"));
        }
    }
    out.retain(|s| !s.is_empty());
    out
}

/// The home folder of the user, where the paths of this computer begin.
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

/// The secrets of the state `app` is in. `exe_dir` and `work_root` are the program's folders,
/// `env` holds the keys, `token` is the tool server's.
pub fn secret_set(
    app: &TradingApp,
    env: &AiEnv,
    token: Option<&str>,
    exe_dir: Option<&Path>,
    work_root: &Path,
) -> SecretSet {
    let mut set = SecretSet::default();
    let account = app.session().and_then(|s| s.account()).map(|a| a.to_string());
    set.accounts.extend(account);
    set.accounts.push(app.cfg.account.clone());
    set.accounts.push(app.login.account.clone());
    set.secrets.push(app.login.password.clone());
    set.secrets.push(app.cfg.password.as_str().to_string());
    set.secrets.extend(env.file_values().map(str::to_string));
    set.secrets.extend(token.map(str::to_string));
    let conn = &app.cfg.connection;
    set.gateway.extend(address_forms(&conn.addr, &conn.backup_ports));
    for c in &conn.ca_candidates {
        set.paths.push(c.path.display().to_string());
        set.paths.push(c.written.clone());
        if let Some(name) = c.path.file_name() {
            set.paths.push(name.to_string_lossy().into_owned());
        }
    }
    set.paths.extend(conn.file.iter().map(|p| p.display().to_string()));
    set.paths
        .extend(app.cfg.env_file.iter().map(|p| p.display().to_string()));
    set.paths.extend(exe_dir.iter().map(|p| p.display().to_string()));
    set.paths.push(work_root.display().to_string());
    if let Ok(exe) = std::env::current_exe() {
        set.paths.push(exe.display().to_string());
    }
    set.paths.extend(home_dir().iter().map(|p| p.display().to_string()));
    set
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_hidden_whole_by_host_and_with_each_port() {
        let forms = address_forms("gateway.example:8888", &[8889, 8890]);
        for f in [
            "gateway.example:8888",
            "gateway.example",
            "gateway.example:8889",
            "gateway.example:8890",
        ] {
            assert!(forms.contains(&f.to_string()), "{f}");
        }
        assert_eq!(address_forms("", &[1]), Vec::<String>::new());
        assert!(address_forms("https://gw.example/", &[]).contains(&"gw.example".to_string()));
    }
}
