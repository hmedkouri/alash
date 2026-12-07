//! A fake harness first on the PATH records the exact arguments alash passes. This is what
//! catches a dropped `--tools=` or `-s read-only`.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};

const FAKE: &str = r#"#!/bin/sh
if [ "$1" = features ]; then
  for f in $FAKE_FEATURES; do echo "$f stable true"; done
  exit 0
fi
if [ "$1" = mcp ]; then
  printf '%s' "$FAKE_MCP"
  exit 0
fi
if [ -n "$FAKE_SLEEP" ]; then
  echo "$FAKE_STDERR" >&2
  echo $$ > "$FAKE_PID"
  exec sleep "$FAKE_SLEEP"
fi
printf '%s\n' "$@" > "$FAKE_ARGS"
echo "base=${ANTHROPIC_BASE_URL-unset}" >> "$FAKE_ARGS"
[ -n "$FAKE_WARN" ] && printf '%s\n' "$FAKE_WARN" >&2
printf '%s\n' "$FAKE_REPLY"
exit "${FAKE_EXIT:-0}"
"#;

/// Stands in for curl, so no test reaches the network. Prints what `-w %{redirect_url}`
/// would: the address GitHub redirects the latest release to.
const FAKE_CURL: &str = r#"#!/bin/sh
[ -n "$FAKE_CURL_SLEEP" ] && exec sleep "$FAKE_CURL_SLEEP"
printf '%s' "$FAKE_LATEST"
exit "${FAKE_CURL_EXIT:-0}"
"#;

const ALL_FEATURES: &str = "shell_tool unified_exec view_image goals multi_agent apps plugins";

const MCP_LIST: &str = "[\n  {\n    \"name\": \"probe\",\n    \"enabled\": true,\n    \"transport\": {\n      \"type\": \"stdio\"\n    }\n  },\n  {\n    \"name\": \"remote_x\",\n    \"enabled\": true,\n    \"transport\": {\n      \"type\": \"streamable_http\"\n    }\n  }\n]\n";

struct Run {
    out: Output,
    args: String,
    /// The config file after the run.
    config: String,
}

/// Runs alash with fake `claude` and `codex` as the only programs on the PATH.
fn alash(test: &str, args: &[&str], env: &[(&str, &str)]) -> Run {
    alash_with(test, args, env, "")
}

/// The same, with `config` as the config file.
fn alash_with(test: &str, args: &[&str], env: &[(&str, &str)], config: &str) -> Run {
    let dir: PathBuf = std::env::temp_dir().join(format!("alash-{}-{test}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    for name in ["claude", "codex"] {
        let path = dir.join(name);
        fs::write(&path, FAKE).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let curl = dir.join("curl");
    fs::write(&curl, FAKE_CURL).unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o755)).unwrap();
    let record = dir.join("args");
    let config_file = write_config(&dir, config);
    let out = Command::new(env!("CARGO_BIN_EXE_alash"))
        .args(args)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
        .env("XDG_CONFIG_HOME", &dir)
        .env("FAKE_ARGS", &record)
        .env("FAKE_REPLY", "ls -la")
        .env("FAKE_FEATURES", ALL_FEATURES)
        .env("FAKE_MCP", MCP_LIST)
        .envs(env.iter().copied())
        .output()
        .unwrap();
    let args = fs::read_to_string(&record).unwrap_or_default();
    let config = fs::read_to_string(&config_file).unwrap_or_default();
    fs::remove_dir_all(&dir).unwrap();
    Run { out, args, config }
}

/// Writes `config` as the alash config file under `dir`, the XDG_CONFIG_HOME of a run.
fn write_config(dir: &std::path::Path, config: &str) -> PathBuf {
    let file = dir.join("alash").join("config");
    if !config.is_empty() {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, config).unwrap();
    }
    file
}

fn stdout(r: &Run) -> String {
    String::from_utf8_lossy(&r.out.stdout).into_owned()
}

#[test]
fn claude_gets_exactly_the_tools_off_arguments() {
    let r = alash("claude", &["ask", "-n", "means", "what?"], &[]);
    assert!(r.out.status.success());
    assert_eq!(stdout(&r), "ls -la\n");
    let (args, prompt) = r.args.split_once("--\n").unwrap();
    assert_eq!(
        args,
        "-p\n--model\nhaiku\n--strict-mcp-config\n--setting-sources\n\n--tools=\n--no-session-persistence\n"
    );
    assert!(prompt.starts_with("You have no tools in this session"));
    assert!(prompt.ends_with("\n\n-n means what?\nbase=unset\n"));
}

#[test]
fn codex_gets_exactly_the_tools_off_arguments() {
    let r = alash_with(
        "codex",
        &["ask", "@codex", "hello", "there"],
        &[],
        "model.codex=m1\n",
    );
    assert!(r.out.status.success());
    let (args, prompt) = r.args.split_once("--\n").unwrap();
    assert!(prompt.starts_with("You have no tools in this session"));
    assert!(prompt.ends_with("\n\nhello there\nbase=unset\n"));
    assert_eq!(
        args,
        "exec\n--ignore-rules\n-s\nread-only\n--ephemeral\n\
         --skip-git-repo-check\n--color\nnever\n-c\nproject_doc_max_bytes=0\n-c\n\
         web_search=disabled\n--disable\nshell_tool\n--disable\nunified_exec\n--disable\n\
         view_image\n--disable\ngoals\n--disable\nmulti_agent\n--disable\napps\n--disable\n\
         plugins\n-c\nmcp_servers.probe.enabled=false\n-c\n\
         mcp_servers.remote_x.enabled=false\n-m\nm1\n"
    );
}

#[test]
fn codex_is_refused_when_a_tool_cannot_be_switched_off() {
    let r = alash(
        "refuse",
        &["ask", "@codex", "hi"],
        &[("FAKE_FEATURES", "unified_exec goals")],
    );
    assert!(!r.out.status.success());
    assert_eq!(r.args, "", "codex must not be run");
    assert!(String::from_utf8_lossy(&r.out.stderr).contains("shell_tool"));
}

#[test]
fn codex_is_refused_when_its_mcp_servers_cannot_be_listed() {
    let r = alash(
        "mcp",
        &["ask", "@codex", "hi"],
        &[("FAKE_MCP", "something else")],
    );
    assert!(!r.out.status.success());
    assert_eq!(r.args, "", "codex must not be run");
    assert!(String::from_utf8_lossy(&r.out.stderr).contains("MCP server list"));
}

#[test]
fn the_config_file_selects_model_harness_and_base_url() {
    let config = "# mine\nmodel.claude=opus\nbase_url=http://127.0.0.1:1\n";
    let r = alash_with("env", &["ask", "hi"], &[], config);
    assert!(r.args.contains("--model\nopus\n"));
    assert!(r.args.ends_with("base=http://127.0.0.1:1\n"));

    let r = alash_with(
        "env2",
        &["ask", "codex", "is", "what"],
        &[],
        "harness=codex\n",
    );
    assert!(
        r.args.starts_with("exec\n"),
        "the default harness comes from the config file"
    );
    assert!(
        r.args.contains("\n\ncodex is what\n"),
        "a bare first word is never a marker"
    );

    let r = alash("env3", &["ask", "--", "@codex", "hi"], &[]);
    assert!(r.args.starts_with("-p\n") && r.args.contains("\n\n@codex hi\n"));
}

#[test]
fn why_sends_the_command_and_its_status() {
    let r = alash(
        "why",
        &["why", "2", "\t ls /nope"],
        &[("ALASH_SHELL", "zsh")],
    );
    assert!(r.out.status.success());
    assert!(r.args.contains(
        "\n\nThis zsh command exited with status 2: ls /nope\nYou cannot see what it printed. \
         Answer in at most four lines: the most likely cause in one or two sentences, then \
         the one most likely fix as a command. Do not restate the command, do not guess at \
         its output, and do not list alternatives.\n"
    ));
    assert!(!r.args.contains("--max-turns"));
}

#[test]
fn cmd_places_one_line_and_shows_anything_else() {
    let r = alash(
        "place",
        &["cmd", "list files"],
        &[("FAKE_REPLY", "```sh\nls -la\n```")],
    );
    assert!(r.out.status.success());
    assert_eq!(stdout(&r), "ls -la\n");
    assert!(r
        .args
        .contains("--no-session-persistence\n--max-turns\n1\n--\n"));
    assert!(r.args.contains("that does: list files"));

    let r = alash(
        "question",
        &["cmd", "delete it"],
        &[("FAKE_REPLY", "Delete what?")],
    );
    assert!(!r.out.status.success());
    assert_eq!(stdout(&r), "Delete what?\n");

    let r = alash(
        "failed",
        &["cmd", "x"],
        &[("FAKE_REPLY", "Not logged in"), ("FAKE_EXIT", "1")],
    );
    assert!(!r.out.status.success());
    assert!(stdout(&r).contains("claude is not logged in"));
    assert!(r.out.stderr.is_empty(), "the key binding shows stdout only");
}

#[test]
fn a_missing_harness_says_what_to_do() {
    let out = Command::new(env!("CARGO_BIN_EXE_alash"))
        .args(["ask", "hi"])
        .env_clear()
        .env("PATH", "/nonexistent")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("claude is not installed"));
}

/// A directory holding fake harnesses that hang, and the file their pid is written to.
fn hanging(test: &str) -> (PathBuf, PathBuf) {
    let dir: PathBuf = std::env::temp_dir().join(format!("alash-{}-{test}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    for name in ["claude", "codex"] {
        let path = dir.join(name);
        fs::write(&path, FAKE).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let pid = dir.join("pid");
    (dir, pid)
}

/// alash with a one-second time limit and a harness that hangs.
fn hanging_alash(dir: &std::path::Path, pid: &std::path::Path, args: &[&str]) -> Command {
    write_config(dir, "timeout=1\n");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_alash"));
    cmd.args(args)
        .env_clear()
        .env("XDG_CONFIG_HOME", dir)
        .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
        .env("FAKE_FEATURES", ALL_FEATURES)
        .env("FAKE_MCP", "[]\n")
        .env("FAKE_SLEEP", "30")
        .env("FAKE_STDERR", "ERROR: Reconnecting... waiting for network")
        .env("FAKE_PID", pid);
    cmd
}

fn alive(pid: &str) -> bool {
    Command::new("kill")
        .args(["-0", pid.trim()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

#[test]
fn a_harness_that_never_answers_is_stopped_and_what_it_said_is_shown() {
    let (dir, pid) = hanging("timeout");
    let started = std::time::Instant::now();
    let out = hanging_alash(&dir, &pid, &["ask", "@codex", "hi"])
        .output()
        .unwrap();
    assert!(
        started.elapsed().as_secs() < 5,
        "alash must not wait for the harness"
    );
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("ERROR: Reconnecting... waiting for network"),
        "{err}"
    );
    assert!(err.contains("codex did not answer within 1 s"), "{err}");
    assert!(
        !alive(&fs::read_to_string(&pid).unwrap()),
        "the harness must be gone"
    );
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_key_binding_reports_a_timeout_on_stdout() {
    let (dir, pid) = hanging("timeout-cmd");
    let out = hanging_alash(&dir, &pid, &["cmd", "list files"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("claude did not answer within 1 s"));
    assert!(!alive(&fs::read_to_string(&pid).unwrap()));
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn stopping_alash_stops_the_harness() {
    let (dir, pid) = hanging("sigterm");
    let mut child = hanging_alash(&dir, &pid, &["ask", "hi"])
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let waited = std::time::Instant::now();
    while !pid.exists() || fs::read_to_string(&pid).unwrap().trim().is_empty() {
        assert!(
            waited.elapsed().as_secs() < 5,
            "the fake harness never started"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let harness = fs::read_to_string(&pid).unwrap();
    assert!(alive(&harness));
    Command::new("kill")
        .arg(child.id().to_string())
        .status()
        .unwrap();
    assert!(!child.wait().unwrap().success());
    assert!(!alive(&harness), "the harness must not outlive alash");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_bad_time_limit_says_what_to_do() {
    let r = alash_with("badlimit", &["ask", "hi"], &[], "timeout=soon\n");
    assert!(!r.out.status.success());
    assert_eq!(r.args, "", "the harness must not be run");
    assert!(String::from_utf8_lossy(&r.out.stderr).contains("timeout=soon in "));
}

const ALL_FLAGS: &str =
    "v1 --print --model --tools --setting-sources --strict-mcp-config --no-session-persistence \
     --sandbox --ephemeral --skip-git-repo-check --ignore-rules --disable --color";

#[test]
fn the_doctor_reports_every_check_as_a_table_row() {
    let r = alash("doctor", &["ask", "--doctor"], &[("FAKE_REPLY", ALL_FLAGS)]);
    let out = stdout(&r);
    assert!(r.out.status.success(), "{out}");
    assert!(out.starts_with("alash doctor v"), "{out}");
    assert!(!out.contains('\x1b'), "piped output has no colour codes");
    for check in [
        "version",
        "shell",
        "why",
        "key binding",
        "config",
        "claude",
        "claude model",
        "claude tools",
        "claude round trip",
        "codex",
        "codex model",
        "codex tools",
        "codex mcp",
        "codex instructions",
        "codex round trip",
        "base URL",
    ] {
        assert!(
            out.contains(&format!("\n│ {check} ")),
            "missing row {check}:\n{out}"
        );
    }
    assert!(out.contains("switched off by name: probe, remote_x"));
    assert!(out.contains("claude round trip  │ · skip"));
}

#[test]
fn the_doctor_fails_only_when_the_default_harness_cannot_work() {
    // codex cannot switch a tool off: a warning while claude is the default.
    let broken = [("FAKE_REPLY", ALL_FLAGS), ("FAKE_FEATURES", "goals")];
    let r = alash("doctor-warn", &["ask", "--doctor"], &broken);
    assert!(r.out.status.success());
    assert!(stdout(&r).contains("codex tools        │ ⚠ warn │ NOT off"));

    let r = alash_with(
        "doctor-fail",
        &["ask", "--doctor"],
        &broken,
        "harness=codex\n",
    );
    assert!(!r.out.status.success());
    assert!(stdout(&r).contains("codex tools        │ ✗ fail │ NOT off"));
}

const SIGN_IN: &str = "Warning: this sign-in ends between 2026-12-03 and 2026-12-06.";

#[test]
fn a_warning_from_a_harness_that_succeeds_is_passed_on() {
    let r = alash("warn", &["ask", "hi"], &[("FAKE_WARN", SIGN_IN)]);
    assert!(r.out.status.success());
    assert_eq!(stdout(&r), "ls -la\n", "a pipe receives only the answer");
    assert_eq!(
        String::from_utf8_lossy(&r.out.stderr),
        format!("{SIGN_IN}\n")
    );

    let r = alash(
        "warn-why",
        &["why", "2", "ls /nope"],
        &[("FAKE_WARN", SIGN_IN)],
    );
    assert_eq!(
        String::from_utf8_lossy(&r.out.stderr),
        format!("{SIGN_IN}\n")
    );

    let r = alash("no-warn", &["ask", "hi"], &[]);
    assert!(r.out.stderr.is_empty());
}

#[test]
fn the_key_binding_gets_the_command_first_and_the_warning_after() {
    let r = alash(
        "warn-cmd",
        &["cmd", "list files"],
        &[("FAKE_WARN", SIGN_IN)],
    );
    assert!(r.out.status.success(), "the command is still placed");
    assert_eq!(stdout(&r), format!("ls -la\n{SIGN_IN}\n"));
    assert!(r.out.stderr.is_empty());
}

#[test]
fn only_codex_lines_that_are_warnings_are_passed_on() {
    let banner = "OpenAI Codex v0.171.0\n--------\nworkdir: /tmp\n--------\nuser\n\
                  warning: Falling back from WebSockets to HTTPS transport.\ncodex\ntokens used";
    let r = alash(
        "warn-codex",
        &["ask", "@codex", "hi"],
        &[("FAKE_WARN", banner)],
    );
    assert!(r.out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&r.out.stderr),
        "warning: Falling back from WebSockets to HTTPS transport.\n"
    );
}

const TAG: &str = "https://github.com/hmedkouri/alash/releases/tag/v";

#[test]
fn the_doctor_reports_a_newer_release() {
    let newer = format!("{TAG}999.0.0");
    let env = [("FAKE_REPLY", ALL_FLAGS), ("FAKE_LATEST", newer.as_str())];
    let r = alash("version-new", &["ask", "--doctor"], &env);
    let out = stdout(&r);
    assert!(
        r.out.status.success(),
        "a newer release is a warning, not a failure"
    );
    assert!(out.contains("│ version            │ ⚠ warn │"), "{out}");
    assert!(out.contains("999.0.0 is available"));
    assert!(out.contains("version: update with `cargo install alash`"));

    let same = format!("{TAG}{}", env!("CARGO_PKG_VERSION"));
    let env = [("FAKE_REPLY", ALL_FLAGS), ("FAKE_LATEST", same.as_str())];
    let r = alash("version-same", &["ask", "--doctor"], &env);
    assert!(stdout(&r).contains("│ version            │ ✓ pass │"));
    assert!(stdout(&r).contains("is the latest release"));
}

#[test]
fn the_doctor_survives_a_version_check_that_cannot_be_made() {
    let failing = [("FAKE_REPLY", ALL_FLAGS), ("FAKE_CURL_EXIT", "6")];
    let r = alash("version-fail", &["ask", "--doctor"], &failing);
    assert!(r.out.status.success());
    assert!(stdout(&r).contains("│ version            │ · skip │"));
    assert!(stdout(&r).contains("could not be checked"));

    let started = std::time::Instant::now();
    let hanging = [("FAKE_REPLY", ALL_FLAGS), ("FAKE_CURL_SLEEP", "60")];
    let r = alash("version-hang", &["ask", "--doctor"], &hanging);
    assert!(
        started.elapsed().as_secs() < 15,
        "the doctor must not wait for curl"
    );
    assert!(r.out.status.success());
    assert!(stdout(&r).contains("could not be checked"));

    let off = [("FAKE_REPLY", ALL_FLAGS), ("FAKE_LATEST", "x/v9.9.9")];
    let r = alash_with(
        "version-off",
        &["ask", "--doctor"],
        &off,
        "update_check=off\n",
    );
    assert!(stdout(&r).contains("check switched off by update_check=off"));
}

#[test]
fn init_stamps_the_shell_code_with_the_version() {
    for shell in ["zsh", "bash"] {
        let r = alash("init", &["init", shell], &[]);
        let code = stdout(&r);
        assert!(r.out.status.success());
        assert!(
            code.contains(concat!("ALASH_INIT=", env!("CARGO_PKG_VERSION"), " ")),
            "{code}"
        );
        assert!(!code.contains("@VERSION@"));
    }
}

#[test]
fn the_doctor_tells_a_shell_from_before_an_upgrade_from_one_never_set_up() {
    let version = env!("CARGO_PKG_VERSION");
    let current = [
        ("FAKE_REPLY", ALL_FLAGS),
        ("ALASH_SHELL", "zsh"),
        ("ALASH_WHY", "1"),
        ("ALASH_KEY", "1"),
        ("ALASH_INIT", version),
    ];
    let out = stdout(&alash("shell-current", &["ask", "--doctor"], &current));
    assert!(
        out.contains("│ shell              │ ✓ pass │ called from the zsh `ask` function"),
        "{out}"
    );

    // What a shell started under an older alash passes: no version, no evidence.
    let old = [("FAKE_REPLY", ALL_FLAGS), ("ALASH_SHELL", "zsh")];
    let r = alash("shell-old", &["ask", "--doctor"], &old);
    let out = stdout(&r);
    assert!(r.out.status.success(), "a stale shell is a warning");
    assert!(
        out.contains("│ shell              │ ⚠ warn │ this zsh loaded alash from an older version"),
        "{out}"
    );
    assert!(out.contains("open a new shell, or run: eval \"$(alash init zsh)\""));
}

/// A private runtime directory for the memory tests, emptied first.
fn runtime(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("alash-rt-{}-{test}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn a_follow_up_in_the_same_shell_gets_the_previous_exchange() {
    let rt = runtime("follow");
    let rt = rt.to_str().unwrap();
    let env = |pid, reply| {
        [
            ("XDG_RUNTIME_DIR", rt),
            ("ALASH_PID", pid),
            ("FAKE_REPLY", reply),
        ]
    };

    let r = alash(
        "follow1",
        &["why", "2", "make", "@claude"],
        &env("42", "missing rule"),
    );
    assert!(
        !r.args.contains("previous exchange"),
        "nothing to recall yet"
    );

    let r = alash(
        "follow2",
        &["ask", "how", "do", "I", "fix", "it?"],
        &env("42", "x"),
    );
    assert!(r.args.contains(
        "Question: why did this command fail with exit status 2: make\nYour answer: missing rule\n"
    ));
    assert!(
        r.args.ends_with("\n\nhow do I fix it?\nbase=unset\n"),
        "{}",
        r.args
    );

    let r = alash("follow3", &["ask", "unrelated"], &env("43", "x"));
    assert!(
        !r.args.contains("previous exchange"),
        "another shell has its own memory"
    );

    let r = alash(
        "follow4",
        &["ask", "unrelated"],
        &[("ALASH_PID", "42"), ("FAKE_REPLY", "x")],
    );
    assert!(
        !r.args.contains("previous exchange"),
        "no runtime dir, no memory"
    );
    fs::remove_dir_all(rt).unwrap();
}

#[test]
fn memory_is_forgotten_after_ten_minutes_or_a_change_of_directory() {
    let rt = runtime("forget");
    let here = std::env::current_dir().unwrap().display().to_string();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    fs::create_dir_all(rt.join("alash")).unwrap();
    let env = [
        ("XDG_RUNTIME_DIR", rt.to_str().unwrap()),
        ("ALASH_PID", "7"),
    ];
    for (at, dir, kept) in [
        (now - 60, here.as_str(), true),
        (now - 601, here.as_str(), false),
        (now - 60, "/elsewhere", false),
    ] {
        fs::write(rt.join("alash/7"), format!("{at}\0{dir}\0old q\0old a")).unwrap();
        let r = alash("forget", &["ask", "next"], &env);
        assert_eq!(
            r.args.contains("Question: old q\nYour answer: old a"),
            kept,
            "{at} {dir}"
        );
    }
    fs::remove_dir_all(&rt).unwrap();
}

#[test]
fn a_marker_sets_the_model_for_one_call() {
    let r = alash_with(
        "marker-model",
        &["ask", "@claude:opus", "hi"],
        &[],
        "model.claude=sonnet\n",
    );
    assert!(r.out.status.success());
    assert!(r.args.contains("--model\nopus\n"), "{}", r.args);

    let r = alash("marker-codex", &["cmd", "@codex:qwen3:8b list files"], &[]);
    assert!(r.args.contains("-m\nqwen3:8b\n"), "{}", r.args);
}

#[test]
fn a_model_is_saved_only_after_it_answers() {
    let r = alash("set-model", &["ask", "--model", "@claude", "opus"], &[]);
    assert!(r.out.status.success());
    assert!(r.args.contains("--model\nopus\n"), "it is tried first");
    assert_eq!(r.config, "model.claude=opus\n");

    let r = alash_with(
        "set-bad",
        &["ask", "--model", "@claude", "opsu"],
        &[("FAKE_REPLY", "model not found"), ("FAKE_EXIT", "1")],
        "model.claude=sonnet\n",
    );
    assert!(!r.out.status.success());
    assert!(
        String::from_utf8_lossy(&r.out.stderr).contains("opsu did not answer, so it was not saved")
    );
    assert_eq!(r.config, "model.claude=sonnet\n");

    let r = alash_with(
        "set-default",
        &["ask", "--model", "@claude", "default"],
        &[],
        "# mine\nmodel.claude=sonnet\n",
    );
    assert!(r.out.status.success());
    assert_eq!(r.args, "", "the built-in default is not tried");
    assert_eq!(r.config, "# mine\n");

    let r = alash(
        "set-flag",
        &["ask", "--model", "@claude", "--tools=all"],
        &[],
    );
    assert!(!r.out.status.success());
    assert_eq!(r.args, "");
    assert_eq!(r.config, "");
}

#[test]
fn without_a_terminal_the_menus_print_their_usage() {
    let r = alash("menu-model", &["ask", "--model", "@claude"], &[]);
    assert!(!r.out.status.success());
    assert!(String::from_utf8_lossy(&r.out.stderr).contains("usage: ask --model"));

    let r = alash("menu-harness", &["ask", "--harness"], &[]);
    assert!(!r.out.status.success());
    assert!(String::from_utf8_lossy(&r.out.stderr).contains("usage: ask --harness"));
}

#[test]
fn the_models_and_the_harness_are_shown_and_set() {
    let r = alash_with("show", &["ask", "--model"], &[], "model.codex=m1\n");
    assert_eq!(stdout(&r), "claude  haiku (built-in)\ncodex   m1 (saved)\n");

    let r = alash("harness", &["ask", "--harness", "codex"], &[]);
    assert!(r.out.status.success());
    assert_eq!(r.config, "harness=codex\n");

    let r = alash("harness-bad", &["ask", "--harness", "gemini"], &[]);
    assert!(!r.out.status.success());
    assert_eq!(r.config, "");
}

#[test]
fn the_old_variables_are_ignored_and_the_doctor_names_them() {
    let old = [("ASK_MODEL", "opus"), ("ALASH_HARNESS", "codex")];
    let r = alash("old", &["ask", "hi"], &old);
    assert!(r.args.starts_with("-p\n--model\nhaiku\n"), "{}", r.args);

    let r = alash(
        "old-doctor",
        &["ask", "--doctor"],
        &[old[0], old[1], ("FAKE_REPLY", ALL_FLAGS)],
    );
    let out = stdout(&r);
    assert!(
        out.contains("ASK_MODEL, ALASH_HARNESS set and ignored"),
        "{out}"
    );
    assert!(out.contains("ask --model @claude <model>"), "{out}");
}
