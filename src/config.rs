//! alash's settings, from `$XDG_CONFIG_HOME/alash/config` (`~/.config/alash/config`):
//! one `key=value` per line, `#` starts a comment line. No file means built-in defaults.

use crate::harness::{valid_model, Harness};
use std::path::PathBuf;
use std::sync::OnceLock;

/// Every key the file may hold.
pub const KEYS: [&str; 6] = [
    "harness",
    "model.claude",
    "model.codex",
    "base_url",
    "timeout",
    "update_check",
];

/// The environment variables these settings replaced, with what replaces each. alash
/// ignores them; the doctor reports one still set.
pub const OLD_VARS: [(&str, &str); 6] = [
    ("ASK_MODEL", "ask --model @claude <model>"),
    ("ALASH_CODEX_MODEL", "ask --model @codex <model>"),
    ("ALASH_HARNESS", "ask --harness <name>"),
    ("ALASH_BASE_URL", "base_url=<url> in the config file"),
    ("ALASH_TIMEOUT", "timeout=<seconds> in the config file"),
    (
        "ALASH_NO_UPDATE_CHECK",
        "update_check=off in the config file",
    ),
];

pub fn path() -> Option<PathBuf> {
    // A relative XDG_CONFIG_HOME is invalid by the XDG spec and is ignored.
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|d| d.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })?;
    Some(dir.join("alash").join("config"))
}

/// The path as shown in messages.
pub fn shown() -> String {
    path().map_or("the alash config file".into(), |p| p.display().to_string())
}

pub struct Parsed {
    values: Vec<(String, String)>,
    /// What is wrong in the file, one line each, for the doctor.
    pub problems: Vec<String>,
}

pub fn parse(text: &str) -> Parsed {
    let mut values = Vec::new();
    let mut problems = Vec::new();
    for (n, line) in text.lines().enumerate().map(|(i, l)| (i + 1, l.trim())) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            problems.push(format!("line {n} is not key=value"));
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        if !KEYS.contains(&key) {
            problems.push(format!("line {n}: unknown key {key}"));
            continue;
        }
        if let Some(bad) = check(key, value) {
            problems.push(format!("line {n}: {bad}"));
        }
        values.retain(|(k, _)| k != key);
        values.push((key.to_string(), value.to_string()));
    }
    Parsed { values, problems }
}

/// What is wrong with a value, if anything.
fn check(key: &str, value: &str) -> Option<String> {
    let ok = match key {
        "harness" => Harness::from_name(value).is_some(),
        "model.claude" | "model.codex" => valid_model(value),
        "timeout" => value.parse::<u64>().is_ok_and(|s| s > 0),
        "update_check" => matches!(value, "on" | "off"),
        _ => true,
    };
    (!ok).then(|| format!("{key}={value} is not valid"))
}

/// The file as read when first asked. Unreadable is reported, missing is not.
pub fn loaded() -> &'static Parsed {
    static LOADED: OnceLock<Parsed> = OnceLock::new();
    LOADED.get_or_init(|| match path().map(std::fs::read_to_string) {
        Some(Ok(text)) => parse(&text),
        Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => Parsed {
            values: Vec::new(),
            problems: vec![format!("could not be read: {e}")],
        },
        _ => parse(""),
    })
}

/// The value of a key, when set and not empty.
pub fn get(key: &str) -> Option<&'static str> {
    loaded()
        .values
        .iter()
        .find(|(k, v)| k == key && !v.is_empty())
        .map(|(_, v)| v.as_str())
}

/// `text` with `key` set to `value`, or removed when `value` is None. Comments and other
/// lines are kept as they are.
fn with(text: &str, key: &str, value: Option<&str>) -> String {
    let is_key = |l: &str| l.split_once('=').is_some_and(|(k, _)| k.trim() == key);
    let mut lines: Vec<String> = text
        .lines()
        .filter(|l| !is_key(l))
        .map(String::from)
        .collect();
    if let Some(v) = value {
        lines.push(format!("{key}={v}"));
    }
    lines.iter().map(|l| format!("{l}\n")).collect()
}

/// Saves one setting. The file is replaced whole by a rename, so a reader never sees half
/// of it. Readable by the user only.
pub fn set(key: &str, value: Option<&str>) -> Result<(), String> {
    let path = path().ok_or(
        "Neither XDG_CONFIG_HOME nor HOME is set, so alash has nowhere to save its settings.",
    )?;
    let failed = |e: std::io::Error| format!("could not save {}: {e}", path.display());
    let dir = path.parent().expect("the path has a folder");
    std::fs::create_dir_all(dir).map_err(failed)?;
    let old = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(failed(e)),
    };
    let tmp = dir.join(format!(".config.{}", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&tmp).and_then(|mut f| {
        use std::io::Write;
        f.write_all(with(&old, key, value).as_bytes())?;
        f.sync_all()
    });
    written
        .and_then(|()| std::fs::rename(&tmp, &path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            failed(e)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_read_and_problems_named() {
        let p = parse(
            "# mine\nharness = codex\n\nmodel.claude=opus\nmodel.claude=sonnet\ncolour=red\n\
             timeout=soon\nnonsense\nupdate_check=off\nmodel.codex=-x\n",
        );
        let value = |k: &str| {
            p.values
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(value("harness"), Some("codex"));
        assert_eq!(value("model.claude"), Some("sonnet"), "the last line wins");
        assert_eq!(value("update_check"), Some("off"));
        assert_eq!(value("colour"), None);
        assert_eq!(
            p.problems,
            [
                "line 6: unknown key colour",
                "line 7: timeout=soon is not valid",
                "line 8 is not key=value",
                "line 10: model.codex=-x is not valid",
            ]
        );
    }

    #[test]
    fn a_setting_is_replaced_added_or_removed_and_the_rest_kept() {
        let text = "# mine\nharness=codex\nmodel.claude = opus\n";
        assert_eq!(
            with(text, "model.claude", Some("sonnet")),
            "# mine\nharness=codex\nmodel.claude=sonnet\n"
        );
        assert_eq!(
            with(text, "timeout", Some("90")),
            "# mine\nharness=codex\nmodel.claude = opus\ntimeout=90\n"
        );
        assert_eq!(with(text, "harness", None), "# mine\nmodel.claude = opus\n");
        assert_eq!(with("", "harness", Some("claude")), "harness=claude\n");
    }
}
