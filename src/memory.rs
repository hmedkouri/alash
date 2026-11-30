//! Short-term memory: the last `ask` or `why` exchange in this shell, so a follow-up question
//! has context. One file per shell in the user's private runtime directory, forgotten after
//! ten minutes or a change of directory. Memory never makes a question fail: any error just
//! means nothing is remembered.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const FORGET_AFTER_SECS: u64 = 600;
/// A long answer is cut, so the next prompt stays small.
const MAX_ANSWER_CHARS: usize = 2000;

/// `ALASH_PID` is the shell's `$$`, set by the shell functions. Digits only, so it cannot
/// name a path outside the directory. Without a private runtime directory nothing is kept:
/// `XDG_RUNTIME_DIR` on Linux, the per-user `TMPDIR` on macOS.
// ponytail: a pid reused by a new shell within ten minutes, in the same directory, would
// inherit the memory; key on the shell's start time too if that ever happens.
fn file() -> Option<PathBuf> {
    let pid = std::env::var("ALASH_PID").ok()?;
    if pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .or_else(|| cfg!(target_os = "macos").then(|| std::env::var_os("TMPDIR"))?)?;
    Some(PathBuf::from(dir).join("alash").join(pid))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn cwd() -> String {
    std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default()
}

/// The previous exchange, worded to go before the new question, or "" when there is none.
pub fn recall() -> String {
    let Some(text) = file().and_then(|f| std::fs::read_to_string(f).ok()) else {
        return String::new();
    };
    let mut parts = text.splitn(4, '\0');
    let (Some(at), Some(dir), Some(question), Some(answer)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return String::new();
    };
    let fresh = at
        .parse::<u64>()
        .is_ok_and(|at| now().saturating_sub(at) <= FORGET_AFTER_SECS);
    if !fresh || dir != cwd() {
        return String::new();
    }
    format!(
        "Your previous exchange with the user in this shell, a few minutes ago:\n\
         Question: {question}\nYour answer: {answer}\n\n\
         The question below may follow up on it. If it does not, ignore the previous \
         exchange.\n\n"
    )
}

/// Keeps this exchange as the one to recall, replacing the previous one.
pub fn remember(question: &str, answer: &str) {
    let Some(f) = file() else { return };
    let answer: String = answer.chars().take(MAX_ANSWER_CHARS).collect();
    let record = format!("{}\0{}\0{question}\0{answer}", now(), cwd());
    if let Some(dir) = f.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(f, record);
}
