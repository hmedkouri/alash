//! alash: `ask`, `why` and a command-line key binding, answered by an AI CLI the user is
//! already logged in to. Users reach this binary through the shell functions that
//! `alash init <shell>` prints.

/// `println!` that does not panic when the reader has gone away (`ask ... | head -1`).
macro_rules! say {
    ($($arg:tt)*) => {{
        use std::io::Write;
        let _ = writeln!(std::io::stdout(), $($arg)*);
    }};
}

mod config;
mod doctor;
mod harness;
mod memory;
mod widget;

use harness::{split_marker, valid_model, Harness, Picked};
use std::io::IsTerminal;
use std::process::{ExitCode, Stdio};
use widget::Decision;

const USAGE: &str = "\
alash: ask an AI CLI you are already logged in to, with its tools switched off.

Setup, in ~/.zshrc or ~/.bashrc:
  eval \"$(alash init zsh)\"      (or: alash init bash)

Then:
  ask <question>            answer a question; piped input is included (cmd |& ask why)
  ask @codex <question>     use codex for this question (default: claude)
  ask @claude:opus <q>      use another model for this question
  ask -- <question>         for a question that starts with @ or --
  ask --doctor [--live]     check the setup; --live sends one request per harness
  ask --model [@harness [<model>|default]]
                            show or set each harness's model; a model is tried first
  ask --harness [<name>]    set the harness used without a marker
  why                       explain why the previous command failed
  Ctrl-X Ctrl-A             turn what is typed into one command, placed and never run

ask and why remember the previous ask or why in the same shell for ten minutes, until
you change directory, so a follow-up question has its context.

Config, in ~/.config/alash/config, one key=value per line:
  harness             set with ask --harness (default: claude)
  model.claude        set with ask --model (default: haiku)
  model.codex         set with ask --model (default: codex's own)
  base_url            optional base URL for claude, such as a local proxy
  timeout             seconds a harness may take (default: 60, key binding half)
  update_check        off, so the doctor does not ask GitHub for the latest version";

const MODEL_USAGE: &str = "usage: ask --model [@claude|@codex [<model>|default]]";
const HARNESS_USAGE: &str = "usage: ask --harness [claude|codex]";

/// Put before every `ask` and `why` question. With its tools off a model may still answer
/// "Done" or print a tool call as text; this tells it what it can do. See docs/tools-off.md.
const NO_TOOLS: &str = "You have no tools in this session: you cannot run commands, read or \
    write files, or browse. Answer in plain text only. If asked to do something, never say \
    you did it and never write a tool call: say that you cannot, and give the command the \
    user can run.";

fn fail(msg: &str) -> ExitCode {
    eprintln!("{msg}");
    ExitCode::FAILURE
}

fn shell() -> String {
    std::env::var("ALASH_SHELL").unwrap_or_else(|_| "shell".into())
}

fn init(rest: &[String]) -> ExitCode {
    let code = match rest.first().map(String::as_str) {
        Some("zsh") => include_str!("init.zsh"),
        Some("bash") => include_str!("init.bash"),
        _ => return fail("usage: alash init zsh|bash"),
    }
    .replace("@VERSION@", env!("CARGO_PKG_VERSION"));
    print!("{code}");
    ExitCode::SUCCESS
}

/// Sends one question and prints the answer. `picked` is the harness and the question.
/// `short` is how the question is remembered for a follow-up, when not as it was sent.
fn answer(picked: Result<Picked, String>, stdin: Stdio, short: Option<&str>) -> ExitCode {
    let mut asked = String::new();
    let reply = picked.and_then(|(h, model, q)| {
        if q.is_empty() {
            return Err(USAGE.to_string());
        }
        asked = short.unwrap_or(q).to_string();
        h.run(
            model,
            &format!("{NO_TOOLS}\n\n{}{q}", memory::recall()),
            false,
            stdin,
        )
    });
    match reply {
        Ok(reply) => {
            let text = reply.text.trim_end();
            say!("{text}");
            memory::remember(&asked, text);
            // After the answer and on stderr, so a pipe still receives only the answer.
            if !reply.warnings.is_empty() {
                eprintln!("{}", reply.warnings);
            }
            ExitCode::SUCCESS
        }
        Err(e) => fail(&e),
    }
}

fn ask(rest: &[String]) -> ExitCode {
    match rest.first().map(String::as_str) {
        None | Some("--help") => fail(USAGE),
        Some("--doctor") => {
            if doctor::run(rest.iter().any(|a| a == "--live")) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Some("--model") => set_model(&rest[1..]),
        Some("--harness") => set_harness(&rest[1..]),
        Some("--") => {
            let question = rest[1..].join(" ");
            answer(
                Harness::default().map(|h| (h, None, question.trim())),
                Stdio::inherit(),
                None,
            )
        }
        Some(_) => answer(split_marker(&rest.join(" ")), Stdio::inherit(), None),
    }
}

/// `alash why <exit status> <previous command> [@harness]`
fn why(rest: &[String]) -> ExitCode {
    let [status, command, marker @ ..] = rest else {
        return fail("why is a shell function: add `eval \"$(alash init zsh)\"` to your shell.");
    };
    let command = command.trim();
    if command.is_empty() {
        return fail("There is no previous command in this shell's history.");
    }
    let question = format!(
        "{} This {} command exited with status {status}: {command}\n\
         You cannot see what it printed. Answer in at most four lines: the most likely cause \
         in one or two sentences, then the one most likely fix as a command. Do not restate \
         the command, do not guess at its output, and do not list alternatives.",
        marker.join(" "),
        shell()
    );
    let short = format!("why did this command fail with exit status {status}: {command}");
    answer(split_marker(&question), Stdio::null(), Some(&short))
}

fn machine() -> String {
    let os = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|s| {
            let line = s.lines().find_map(|l| l.strip_prefix("PRETTY_NAME="))?;
            Some(line.trim_matches('"').to_string())
        })
        .unwrap_or_else(|| std::env::consts::OS.to_string());
    let var = |k: &str| std::env::var(k).unwrap_or_else(|_| "none".into());
    let mut ctx = format!("{os}, {}", std::env::consts::ARCH);
    if cfg!(target_os = "linux") {
        ctx += &format!(
            ", session {}, DISPLAY={}, WAYLAND_DISPLAY={}",
            var("XDG_SESSION_TYPE"),
            var("DISPLAY"),
            var("WAYLAND_DISPLAY")
        );
    }
    let cwd = std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    format!("{ctx}, {}, cwd {cwd}", shell())
}

/// `alash cmd <typed text>`: everything goes to stdout because the key binding shows it.
/// Exit 0 means the first line of stdout is one command to place, and any lines after it
/// are a warning from the harness to show. Any other exit means stdout is a message.
fn cmd(rest: &[String]) -> ExitCode {
    let reply = split_marker(&rest.join(" ")).and_then(|(h, model, request)| {
        let prompt = format!(
            "Machine: {}. Output only one {} command for exactly this machine, no if/else \
             for other setups, no prose, no code fences, that does: {request}",
            machine(),
            shell()
        );
        h.run(model, &prompt, true, Stdio::null())
    });
    match reply {
        Ok(reply) => match widget::decide(&reply.text) {
            Decision::Place(command) => {
                say!("{command}");
                if !reply.warnings.is_empty() {
                    say!("{}", reply.warnings);
                }
                ExitCode::SUCCESS
            }
            Decision::Message(text) => {
                say!("{text}");
                ExitCode::FAILURE
            }
        },
        Err(e) => {
            say!("{}", widget::clean(&e));
            ExitCode::FAILURE
        }
    }
}

/// Shows `options` numbered and reads the answer: a number picks that option, other text
/// is returned as typed. None when nothing was typed.
fn choose(title: &str, options: &[String]) -> Result<Option<String>, String> {
    eprintln!("{title}");
    for (i, o) in options.iter().enumerate() {
        eprintln!("  {}. {o}", i + 1);
    }
    eprint!("Number or name (Enter to leave it): ");
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| format!("could not read the answer: {e}"))?;
    let line = line.trim();
    Ok(match line.parse::<usize>() {
        _ if line.is_empty() => None,
        Ok(n) if (1..=options.len()).contains(&n) => Some(options[n - 1].clone()),
        Ok(_) => return Err(format!("{line} is not one of the numbers.")),
        Err(_) => Some(line.to_string()),
    })
}

/// `ask --model [@harness [<model>|default]]`
fn set_model(rest: &[String]) -> ExitCode {
    let h = match rest {
        [] => {
            for h in Harness::ALL {
                say!("{:<7} {}", h.name(), h.model_line());
            }
            return ExitCode::SUCCESS;
        }
        [marker, ..] if rest.len() <= 2 => {
            match marker.strip_prefix('@').and_then(Harness::from_name) {
                Some(h) => h,
                None => return fail(MODEL_USAGE),
            }
        }
        _ => return fail(MODEL_USAGE),
    };
    let model = match rest.get(1) {
        Some(m) => m.clone(),
        None if std::io::stdin().is_terminal() => {
            let builtin = format!("default ({})", h.builtin_model().unwrap_or("its own"));
            let mut options = vec![builtin.clone()];
            options.extend(h.known_models().iter().map(|m| m.to_string()));
            let title = format!("{} model, now {}:", h.name(), h.model_line());
            match choose(&title, &options) {
                Ok(Some(m)) if m == builtin => "default".into(),
                Ok(Some(m)) => m,
                Ok(None) => {
                    eprintln!("Nothing changed.");
                    return ExitCode::SUCCESS;
                }
                Err(e) => return fail(&e),
            }
        }
        None => return fail(MODEL_USAGE),
    };
    if model == "default" {
        return match config::set(h.model_key(), None) {
            Ok(()) => {
                let builtin = h.builtin_model().unwrap_or("its own default");
                say!("{} now uses {builtin}.", h.name());
                ExitCode::SUCCESS
            }
            Err(e) => fail(&e),
        };
    }
    if !valid_model(&model) {
        return fail(&format!("{model:?} is not a model name."));
    }
    // Tried before it is saved, so a typo never becomes the default.
    if let Err(e) = h.run(
        Some(&model),
        "Reply with the single word: ok",
        true,
        Stdio::null(),
    ) {
        return fail(&format!(
            "{e}\n{model} did not answer, so it was not saved."
        ));
    }
    match config::set(h.model_key(), Some(&model)) {
        Ok(()) => {
            say!("{} now uses {model}.", h.name());
            ExitCode::SUCCESS
        }
        Err(e) => fail(&e),
    }
}

/// `ask --harness [<name>]`
fn set_harness(rest: &[String]) -> ExitCode {
    let name = match rest {
        [name] => name.trim_start_matches('@').to_string(),
        [] if std::io::stdin().is_terminal() => {
            let options: Vec<String> = Harness::ALL.iter().map(|h| h.name().into()).collect();
            let now = Harness::default().map_or_else(|e| e, |h| h.name().into());
            match choose(
                &format!("Harness used without a marker, now {now}:"),
                &options,
            ) {
                Ok(Some(name)) => name,
                Ok(None) => {
                    eprintln!("Nothing changed.");
                    return ExitCode::SUCCESS;
                }
                Err(e) => return fail(&e),
            }
        }
        _ => return fail(HARNESS_USAGE),
    };
    let Some(h) = Harness::from_name(&name) else {
        return fail(&format!(
            "{name} is not a known harness. {}",
            harness::KNOWN
        ));
    };
    match config::set("harness", Some(h.name())) {
        Ok(()) => {
            say!("{} is now used without a marker.", h.name());
            ExitCode::SUCCESS
        }
        Err(e) => fail(&e),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let rest = args.get(1..).unwrap_or_default();
    match args.first().map(String::as_str) {
        Some("init") => init(rest),
        Some("ask") => ask(rest),
        Some("why") => why(rest),
        Some("cmd") => cmd(rest),
        Some("--version" | "-V") => {
            say!("alash {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        _ => fail(USAGE),
    }
}
