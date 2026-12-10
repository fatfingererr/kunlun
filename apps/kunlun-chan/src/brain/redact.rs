//! The filter every outgoing string made by the program goes through: the account, its name, the
//! gateway's address, the keys, the paths of this computer are replaced by `***`. What the player
//! types in the chat is not made by the program and is sent as it is.

use std::collections::BTreeSet;

use serde_json::Value;

/// The mask that takes the place of a secret.
pub const MASK: &str = "***";
/// The fewest characters of a secret; shorter texts would eat ordinary text.
pub const MIN_LEN: usize = 4;
/// The fewest characters of a holder's name, which is short in Chinese.
pub const MIN_NAME_LEN: usize = 2;

/// What a secret is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NeedleKind {
    /// The account number
    Account,
    /// The name of the account's holder
    AccountName,
    /// The gateway's host or address
    Gateway,
    /// A key, a password or a token
    Secret,
    /// A path of this computer
    Path,
}

impl NeedleKind {
    /// The name written in the log.
    pub fn name(self) -> &'static str {
        match self {
            NeedleKind::Account => "account",
            NeedleKind::AccountName => "account-name",
            NeedleKind::Gateway => "gateway",
            NeedleKind::Secret => "secret",
            NeedleKind::Path => "path",
        }
    }
}

/// One text to hide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Needle {
    /// The text
    pub text: String,
    /// What it is
    pub kind: NeedleKind,
}

/// What the filter is built from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecretSet {
    /// Account numbers
    pub accounts: Vec<String>,
    /// Names of the holders
    pub names: Vec<String>,
    /// Hosts, `host:port` pairs, whole addresses
    pub gateway: Vec<String>,
    /// Keys, passwords, tokens
    pub secrets: Vec<String>,
    /// Paths
    pub paths: Vec<String>,
}

/// The text after the filter and what it took out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scrubbed {
    /// The text
    pub text: String,
    /// How many times each kind of secret was replaced
    pub hits: Vec<(NeedleKind, u32)>,
}

impl Scrubbed {
    /// Whether anything was replaced.
    pub fn is_clean(&self) -> bool {
        self.hits.is_empty()
    }
}

/// The filter.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    needles: Vec<Needle>,
}

/// The forms an account number is also written in: the digits after the letters without their
/// leading zeros when that leaves six or more.
fn account_forms(account: &str) -> Vec<String> {
    let mut out = vec![account.to_string()];
    let digits_at = account.find(|c: char| c.is_ascii_digit()).unwrap_or(account.len());
    let tail = account[digits_at..].trim_start_matches('0');
    if tail.len() >= 6 && tail.len() < account.len() {
        out.push(tail.to_string());
    }
    out
}

/// The forms a path is written in: with the other kind of separator and the doubled backslashes
/// of a quoted string.
fn path_forms(path: &str) -> Vec<String> {
    let trimmed = path.trim_end_matches(['\\', '/']);
    vec![
        trimmed.to_string(),
        trimmed.replace('\\', "/"),
        trimmed.replace('/', "\\"),
        trimmed.replace('\\', "\\\\"),
    ]
}

impl Redactor {
    /// A filter for `set`: duplicates and texts shorter than [`MIN_LEN`] left out, the longest
    /// first so that a short text never cuts a long one in two.
    pub fn build(set: SecretSet) -> Self {
        let mut seen = BTreeSet::new();
        let mut needles = Vec::new();
        let mut add = |text: String, kind: NeedleKind| {
            let text = text.trim().to_string();
            let least = if kind == NeedleKind::AccountName {
                MIN_NAME_LEN
            } else {
                MIN_LEN
            };
            if text.chars().count() >= least && seen.insert(text.clone()) {
                needles.push(Needle { text, kind });
            }
        };
        for a in set.accounts {
            for form in account_forms(&a) {
                add(form, NeedleKind::Account);
            }
        }
        for n in set.names {
            add(n, NeedleKind::AccountName);
        }
        for g in set.gateway {
            add(g, NeedleKind::Gateway);
        }
        for s in set.secrets {
            add(s, NeedleKind::Secret);
        }
        for p in set.paths {
            for form in path_forms(&p) {
                add(form, NeedleKind::Path);
            }
        }
        needles.sort_by(|a, b| b.text.len().cmp(&a.text.len()).then(a.text.cmp(&b.text)));
        Redactor { needles }
    }

    /// How many texts the filter hides.
    pub fn len(&self) -> usize {
        self.needles.len()
    }

    /// Whether the filter hides nothing.
    pub fn is_empty(&self) -> bool {
        self.needles.is_empty()
    }

    /// The texts the filter hides.
    pub fn needles(&self) -> &[Needle] {
        &self.needles
    }

    /// `text` with every secret replaced by [`MASK`].
    pub fn scrub(&self, text: &str) -> Scrubbed {
        let mut out = text.to_string();
        let mut hits: Vec<(NeedleKind, u32)> = Vec::new();
        for needle in &self.needles {
            let count = out.matches(needle.text.as_str()).count();
            if count == 0 {
                continue;
            }
            out = out.replace(needle.text.as_str(), MASK);
            match hits.iter_mut().find(|(k, _)| *k == needle.kind) {
                Some((_, n)) => *n += count as u32,
                None => hits.push((needle.kind, count as u32)),
            }
        }
        Scrubbed { text: out, hits }
    }

    /// Scrubs every string value and every key of `v`, deeply; returns how many replacements.
    pub fn scrub_json(&self, v: &mut Value) -> u32 {
        match v {
            Value::String(s) => {
                let r = self.scrub(s);
                let n = r.hits.iter().map(|(_, n)| *n).sum();
                if n > 0 {
                    *s = r.text;
                }
                n
            }
            Value::Array(items) => items.iter_mut().map(|i| self.scrub_json(i)).sum(),
            Value::Object(map) => {
                let mut total = 0;
                let entries = std::mem::take(map);
                for (key, mut value) in entries {
                    total += self.scrub_json(&mut value);
                    let k = self.scrub(&key);
                    total += k.hits.iter().map(|(_, n)| *n).sum::<u32>();
                    map.insert(k.text, value);
                }
                total
            }
            _ => 0,
        }
    }

    /// Writes what a scrub took out to the log: the kinds and counts, never the texts.
    pub fn log_hits(where_: &str, hits: &[(NeedleKind, u32)]) {
        for (kind, n) in hits {
            tracing::warn!("chan.redact: where={where_} kind={} hits={n}", kind.name());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn golden() -> (Redactor, Vec<&'static str>) {
        let needles = vec![
            "A0010000001",
            "10000001",
            "测试户",
            "gateway.example:8888",
            "gateway.example",
            "sk-test-123456",
            "D:\\kunlun-chan",
            "tok-0123456789abcdef",
        ];
        let set = SecretSet {
            accounts: vec!["A0010000001".into()],
            names: vec!["测试户".into()],
            gateway: vec![
                "gateway.example:8888".into(),
                "gateway.example".into(),
                "gateway.example:8889".into(),
            ],
            secrets: vec!["sk-test-123456".into(), "tok-0123456789abcdef".into()],
            paths: vec!["D:\\kunlun-chan".into()],
        };
        (Redactor::build(set), needles)
    }

    fn assert_clean(r: &Redactor, needles: &[&str], text: &str) {
        for n in needles {
            assert!(!text.contains(n), "{n} in {text}");
        }
        assert!(r.scrub(text).is_clean(), "scrub of the output finds more in {text}");
    }

    #[test]
    fn redact_golden_account_name_gateway() {
        let (r, needles) = golden();
        // A prompt of the program: account, name, address, path, key, token among market facts.
        let prompt = "账号 A0010000001（测试户）经 gateway.example:8888 登入，备援 gateway.example:8889；\
                      资料夹 D:\\kunlun-chan\\accounts，D:/kunlun-chan/x；key sk-test-123456，token tok-0123456789abcdef。\
                      600519 现价 1,523.10，持仓 200 股，浮盈 1,234.50，POC 1520.00。";
        let out = r.scrub(prompt);
        assert_clean(&r, &needles, &out.text);
        for keep in ["600519", "1,523.10", "200 股", "1,234.50", "POC 1520.00"] {
            assert!(out.text.contains(keep), "{keep}");
        }
        let kinds: Vec<NeedleKind> = out.hits.iter().map(|(k, _)| *k).collect();
        for k in [
            NeedleKind::Account,
            NeedleKind::AccountName,
            NeedleKind::Gateway,
            NeedleKind::Secret,
            NeedleKind::Path,
        ] {
            assert!(kinds.contains(&k), "{k:?}");
        }
        // Tool results as JSON: values and keys.
        let mut account = json!({
            "equity": "10,000,000.00",
            "note": "账号 A0010000001 / 10000001",
            "holdings": [{"symbol": "600519", "qty": 200, "name": "贵州茅台"}],
            "A0010000001": 1
        });
        assert!(r.scrub_json(&mut account) >= 3);
        assert_clean(&r, &needles, &account.to_string());
        assert_eq!(account["holdings"][0]["symbol"], "600519");
        assert_eq!(account["holdings"][0]["qty"], 200);
        let mut market = json!({"symbol": "600519", "last": "1523.10", "err": "connect gateway.example:8888 failed"});
        r.scrub_json(&mut market);
        assert_clean(&r, &needles, &market.to_string());
        assert_eq!(market["last"], "1523.10");
        // A persona text with the account put in on purpose, a memory hit, an error message.
        for text in [
            "我的账号是 A0010000001，不能说。",
            "memory: 玩家的账号 10000001 提过",
            "error: tls handshake with gateway.example:8888 timed out, key sk-test-123456",
            "path D:\\\\kunlun-chan\\\\persona",
        ] {
            assert_clean(&r, &needles, &r.scrub(text).text);
        }
    }

    #[test]
    fn redact_json_scrubs_values_and_keys_recursively() {
        let (r, needles) = golden();
        let mut v = json!({
            "a": ["x sk-test-123456", {"deep": {"gateway.example": ["A0010000001", 7, null, true]}}],
            "n": 1.5
        });
        let hits = r.scrub_json(&mut v);
        assert_eq!(hits, 3);
        assert_clean(&r, &needles, &v.to_string());
        assert_eq!(v["n"], 1.5);
        assert_eq!(v["a"][1]["deep"][MASK][1], 7);
    }

    #[test]
    fn the_longest_text_is_replaced_first_and_short_texts_are_not_secrets() {
        let r = Redactor::build(SecretSet {
            gateway: vec!["gateway.example".into(), "gateway.example:8888".into(), "ab".into()],
            ..SecretSet::default()
        });
        assert_eq!(r.len(), 2);
        assert_eq!(r.scrub("gateway.example:8888 and gateway.example").text, "*** and ***");
        assert_eq!(r.scrub("abab").text, "abab");
        // The player's own words are not scrubbed by the program: it never calls scrub on them.
        assert!(Redactor::default().is_empty());
    }
}
