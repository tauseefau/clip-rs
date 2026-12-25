//! Claude Code, Codex or opencode as a text-only chat provider: one-shot, prompt on stdin, reply on stdout.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use axum::http::StatusCode;
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use crate::state::{AppError, AppResult};
use crate::util::{run, tool_command};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Cli {
    ClaudeCode,
    Codex,
    Opencode,
}

impl Cli {
    pub fn name(self) -> &'static str {
        match self {
            Cli::ClaudeCode => "claude",
            Cli::Codex => "codex",
            Cli::Opencode => "opencode",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Cli::ClaudeCode => "Claude Code",
            Cli::Codex => "Codex",
            Cli::Opencode => "opencode",
        }
    }
}

pub fn from_preset(preset: &str) -> Option<Cli> {
    match preset {
        "claude-code" => Some(Cli::ClaudeCode),
        "codex" => Some(Cli::Codex),
        "opencode" => Some(Cli::Opencode),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub struct Located {
    pub program: PathBuf,
    pub wsl: bool,
}

// A non-interactive login shell misses folders installers add in ~/.bashrc (opencode), and an
// interactive one prints the MOTD and finds shell functions (a `claude` wrapper), so add them by hand.
const WSL_PATH: &str = "PATH=\"$PATH:$HOME/.local/bin:$HOME/.opencode/bin:$HOME/.npm-global/bin:$HOME/.bun/bin\"";

fn on_path(name: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) { &["exe", "cmd", "bat"] } else { &[""] };
    std::env::split_paths(&std::env::var_os("PATH")?).find_map(|dir| {
        exts.iter()
            .map(|ext| dir.join(name).with_extension(ext))
            .find(|p| p.is_file())
    })
}

/// Lookups and model lists give up instead of leaving the AI page on "Working…".
const LIST_SECONDS: u64 = if cfg!(test) { 2 } else { 15 };

async fn run_briefly(command: &Path, args: &[String]) -> Option<String> {
    tokio::time::timeout(Duration::from_secs(LIST_SECONDS), run(command, args, None)).await.ok().flatten()
}

async fn in_wsl(name: &str) -> Option<PathBuf> {
    let script = format!("{WSL_PATH}; command -v {name}");
    let out = run_briefly(Path::new("wsl.exe"), &["-e".into(), "bash".into(), "-lc".into(), script]).await?;
    out.lines().map(str::trim).filter(|l| l.starts_with('/')).last().map(PathBuf::from)
}

pub async fn locate(cli: Cli) -> Option<Located> {
    static FOUND: OnceLock<Mutex<HashMap<Cli, Located>>> = OnceLock::new();
    let cache = FOUND.get_or_init(Default::default);
    if let Some(hit) = cache.lock().unwrap().get(&cli) {
        return Some(hit.clone());
    }
    let found = match on_path(cli.name()) {
        Some(program) => Some(Located { program, wsl: false }),
        None if cfg!(windows) => in_wsl(cli.name()).await.map(|program| Located { program, wsl: true }),
        None => None,
    }?;
    // only hits are kept, so installing the CLI and testing again works without a restart
    cache.lock().unwrap().insert(cli, found.clone());
    Some(found)
}

pub fn args(cli: Cli, model: &str) -> Vec<String> {
    let base: &[&str] = match cli {
        Cli::ClaudeCode => &[
            "-p", "--output-format", "text", "--tools", "", "--no-session-persistence",
            "--strict-mcp-config", "--disable-slash-commands",
        ],
        Cli::Codex => &["exec", "--sandbox", "read-only", "--skip-git-repo-check", "--ephemeral", "--color", "never"],
        // the plan agent cannot edit files
        Cli::Opencode => &["run", "--agent", "plan"],
    };
    let mut out: Vec<String> = base.iter().map(|s| s.to_string()).collect();
    if !model.trim().is_empty() {
        out.extend(["--model".into(), model.trim().into()]);
    }
    if cli == Cli::Codex {
        out.push("-".into()); // read the prompt from stdin
    }
    out
}

pub fn flatten(messages: &[Value]) -> String {
    messages
        .iter()
        .map(|m| {
            let role = m["role"].as_str().unwrap_or("user").to_uppercase();
            let content = m["content"].as_str().map(str::to_owned).unwrap_or_else(|| m["content"].to_string());
            format!("{role}:\n{content}")
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub async fn ask(at: &Located, cli: Cli, model: &str, prompt: &str, seconds: u64) -> AppResult<String> {
    let fail = |msg: String| AppError::new(StatusCode::BAD_GATEWAY, msg);
    let label = cli.label();
    // an empty folder: nothing for the CLI to read or change
    let cwd = tempfile::tempdir().map_err(|e| fail(format!("{label}: no temp folder: {e}")))?;
    let mut cmd = if at.wsl {
        let mut c = tool_command(Path::new("wsl.exe"));
        c.args(["-e", "bash", "-lc", &format!("{WSL_PATH}; exec \"$0\" \"$@\"")])
            .arg(&at.program);
        c
    } else {
        tool_command(&at.program)
    };
    cmd.args(args(cli, model))
        .current_dir(cwd.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| fail(format!("{label} could not start: {e}")))?;
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let text = prompt.to_owned();
    let feed = tokio::spawn(async move {
        let _ = stdin.write_all(text.as_bytes()).await;
        let _ = stdin.write_all(b"\n").await;
    });
    let output = match tokio::time::timeout(Duration::from_secs(seconds), child.wait_with_output()).await {
        Ok(out) => out.map_err(|e| fail(format!("{label} failed: {e}")))?,
        Err(_) => {
            return Err(AppError::new(
                StatusCode::GATEWAY_TIMEOUT,
                format!("{label} did not answer within {seconds} s"),
            ))
        }
    };
    let _ = feed.await;
    let reply = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let lines: Vec<&str> = err.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        let tail = lines[lines.len().saturating_sub(3)..].join(" ");
        return Err(fail(format!("{label} failed: {}", if tail.is_empty() { &reply } else { &tail })));
    }
    if reply.is_empty() {
        return Err(fail(format!("{label} gave an empty reply")));
    }
    Ok(reply)
}

pub async fn models(at: &Located, cli: Cli) -> Vec<String> {
    match cli {
        Cli::ClaudeCode => ["sonnet", "opus", "haiku"].map(String::from).to_vec(),
        // Codex has no model listing command; an empty model box uses the Codex default
        Cli::Codex => Vec::new(),
        Cli::Opencode => {
            let out = if at.wsl {
                let script = format!("{WSL_PATH}; exec \"$0\" models");
                run_briefly(Path::new("wsl.exe"), &["-e".into(), "bash".into(), "-lc".into(), script, at.program.display().to_string()]).await
            } else {
                run_briefly(&at.program, &["models".into()]).await
            };
            out.unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;

    // writing a script while another test thread forks gives "Text file busy" on exec: one at a time
    static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn fake(dir: &std::path::Path, body: &str) -> Located {
        use std::os::unix::fs::PermissionsExt;
        let program = dir.join("fake-cli");
        std::fs::write(&program, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        Located { program, wsl: false }
    }

    #[test]
    fn args_claude_has_no_tools() {
        let a = args(Cli::ClaudeCode, "sonnet");
        let i = a.iter().position(|x| x == "--tools").unwrap();
        assert_eq!(a[i + 1], "");
        assert!(a.contains(&"-p".to_string()));
        assert!(a.windows(2).any(|w| w == ["--model", "sonnet"]));
    }
    #[test]
    fn args_codex_read_only() {
        let a = args(Cli::Codex, "");
        assert!(a.windows(2).any(|w| w == ["--sandbox", "read-only"]));
        assert_eq!(a.last().unwrap(), "-");
        assert!(!a.contains(&"--model".to_string()), "empty model uses the CLI's default");
    }
    #[test]
    fn flatten_orders_roles() {
        let p = flatten(&[json!({"role":"system","content":"be brief"}), json!({"role":"user","content":"hi"})]);
        assert!(p.find("be brief").unwrap() < p.find("hi").unwrap());
        assert!(p.starts_with("SYSTEM:"));
    }
    #[test]
    fn presets_map_to_clis() {
        assert_eq!(from_preset("claude-code"), Some(Cli::ClaudeCode));
        assert_eq!(from_preset("opencode").map(Cli::name), Some("opencode"));
        assert_eq!(from_preset("openrouter"), None);
    }
    #[tokio::test]
    async fn ask_returns_stdout() {
        let _one = SERIAL.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let at = fake(dir.path(), "read line; echo \"got $line\"");
        assert_eq!(ask(&at, Cli::Codex, "", "hello", 5).await.unwrap(), "got hello");
    }
    #[tokio::test]
    async fn ask_reports_stderr_on_failure() {
        let _one = SERIAL.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let at = fake(dir.path(), "echo 'Please log in' >&2; exit 1");
        let err = ask(&at, Cli::ClaudeCode, "", "x", 5).await.unwrap_err();
        assert!(err.message.contains("Please log in") && err.message.contains("Claude Code"), "{}", err.message);
    }
    #[tokio::test]
    async fn ask_empty_reply_is_error() {
        let _one = SERIAL.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let at = fake(dir.path(), "cat >/dev/null");
        let err = ask(&at, Cli::Opencode, "", "x", 5).await.unwrap_err();
        assert!(err.message.contains("empty reply"), "{}", err.message);
    }
    #[tokio::test]
    async fn opencode_models_gives_up_on_a_hang() {
        let _one = SERIAL.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let at = fake(dir.path(), "sleep 30");
        let t = std::time::Instant::now();
        assert!(models(&at, Cli::Opencode).await.is_empty());
        assert!(t.elapsed().as_secs() < 10);
    }
    #[tokio::test]
    async fn ask_times_out() {
        let _one = SERIAL.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let at = fake(dir.path(), "sleep 5");
        let err = ask(&at, Cli::Codex, "", "x", 1).await.unwrap_err();
        assert_eq!(err.status.as_u16(), 504);
    }
}
