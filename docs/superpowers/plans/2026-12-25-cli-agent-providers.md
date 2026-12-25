# Coding-agent CLI providers + model picker fixes Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Kinemara's chat features run through Claude Code, Codex or opencode as providers, and the model picker stops letting a half-typed model be saved silently.

**Architecture:** A new `src/agent.rs` finds and runs a CLI one-shot (prompt on stdin, reply text out, empty temp cwd, no tools). `ai.rs` routes the three new presets to it in `complete()`, `models()` and `test_connection()`; everything else keeps the HTTP path. `public/ai.html` gets the options and the picker fixes.

**Tech Stack:** Rust (axum, tokio::process, reqwest), plain HTML/JS page embedded with rust-embed.

**Spec:** `docs/superpowers/specs/2026-12-25-cli-agent-providers-design.md`

## Global Constraints

- Preset ids: `claude-code`, `codex`, `opencode`. Labels: "Claude Code", "Codex", "opencode".
- The CLI never gets tools or write access: Claude Code `--tools ""`, Codex `--sandbox read-only`, all run in a fresh empty temp dir.
- Prompt goes on stdin, never in argv.
- Lookup order: Windows PATH, then `wsl.exe -e bash -lc 'command -v <cli>'` (Windows only), else not found. Linux: PATH only.
- No key is read or sent for CLI presets; base URL and key fields hidden for them.
- Timeouts: callers' seconds (120 chat, 10 test); kill the child on timeout (`kill_on_drop(true)`).
- Build: `~/.cargo/bin/cargo` (cargo is not on PATH). Pages are embedded: rebuild to test the page.
- Repo is public: stage files by name.

## Review Focus

1. CLI installed but not logged in: error on stderr → user sees the CLI's own last stderr lines, not "Missing chat reply". Test in Task 2 (`ask_reports_stderr_on_failure`).
2. CLI prints nothing (exit 0, empty stdout) → error "<Label> gave an empty reply". Test in Task 2 (`ask_empty_reply_is_error`).
3. CLI hangs (e.g. waiting on a login prompt) → killed after the timeout, error names the timeout. Test in Task 2 (`ask_times_out`).
4. Speech set to "Same as chat" while chat is a CLI → voiceover says it needs a speech provider, no HTTP call to an empty URL. Test in Task 3 (`speech_same_as_cli_is_503`).
5. Switching from OpenRouter to a CLI keeps a saved id like `deepseek/...` → the CLI's model list clears it (listModels rule) and Save warns. Task 4 manual check.

---

### Task 1: Model picker fixes

**Files:**
- Modify: `src/ai.rs` (`response()`, ~l.304-335)
- Modify: `public/ai.html` (script, ~l.169-192)
- Test: `src/ai_tests.rs`

**Interfaces:**
- Produces: provider errors (non-401/403) read `Provider rejected model "<model>": <provider message, first 200 chars>`; with no message in the body, `Provider rejected the request (HTTP <code>). Check the base URL and model "<model>".`

- [ ] **Step 1: Write the failing test** `rejected_model_error_names_model_and_reason` in `src/ai_tests.rs`: mock `/v1/chat/completions` returning 400 `{"error":{"message":"dee is not a valid model ID"}}`; save preset custom, chat_model `dee`; POST `ai/test` expecting 502; assert `detail` contains `"dee"` and `not a valid model ID`.
- [ ] **Step 2: Run** `~/.cargo/bin/cargo test rejected_model_error` → FAIL (generic text).
- [ ] **Step 3: Implement** in `response()`: on other non-success, read the body, take `error.message` (or `error` as string, or `detail`), trim to 200 chars, build the message above with `cfg.chat_model`. Drop the provider text if it contains the secret.
- [ ] **Step 4: Run** the test → PASS; full `~/.cargo/bin/cargo test` → PASS.
- [ ] **Step 5: Page fixes** in `public/ai.html`:
  - `listModels()`: keep the typed value when any id contains it (case-insensitive); clear only when none does.
  - On load: call `listModels()` when `data.preset === 'ollama' || data.has_key || isCli(data.preset)`; a failure only sets the status text.
  - On submit: after a successful save, if the datalist has options and the model is not one of them, status `Settings saved. "<model>" is not in the model list; check the name.`
- [ ] **Step 6: Commit** `git add src/ai.rs src/ai_tests.rs public/ai.html && git commit -m "fix(ai): model picker keeps typed text, warns on unknown model, errors name the model"`

### Task 2: `src/agent.rs` CLI runner

**Files:**
- Create: `src/agent.rs` (+ `mod agent;` in `src/main.rs`)
- Modify: `src/util.rs` (make `tool_command` `pub(crate)`)
- Test: in-file `#[cfg(all(test, unix))] mod tests` with fake shell scripts in a temp dir

**Interfaces:**
- Produces:
  - `pub enum Cli { ClaudeCode, Codex, Opencode }` (Copy), `pub fn from_preset(p: &str) -> Option<Cli>`, `Cli::name(self) -> &'static str` ("claude", "codex", "opencode"), `Cli::label(self) -> &'static str`.
  - `pub struct Located { pub program: PathBuf, pub wsl: bool }` (Clone)
  - `pub async fn locate(cli: Cli) -> Option<Located>`: cache only found results (`static OnceLock<Mutex<HashMap<..>>>`) so installing then retrying works.
  - `pub fn args(cli: Cli, model: &str, out: &str) -> Vec<String>`:
    - ClaudeCode: `-p --output-format text --tools "" --no-session-persistence --strict-mcp-config --disable-slash-commands`, plus `--model <m>` when non-empty
    - Codex: `exec --sandbox read-only --skip-git-repo-check --ephemeral --color never -o <out>`, plus `--model <m>`, then `-`
    - Opencode: `run`, plus `--model <m>`; prompt on stdin (if the installed version ignores stdin, use `-f <promptfile> "Answer the attached prompt."` with a `shortcut:` comment)
  - `pub fn flatten(messages: &[Value]) -> String`: `<ROLE>:\n<content>` per message, blank line between, order kept.
  - `pub async fn ask(at: &Located, cli: Cli, model: &str, prompt: &str, seconds: u64) -> AppResult<String>`: fresh temp dir as cwd; when `at.wsl`, run `wsl.exe -e bash -lc '<name> "$@"' _ <args>` and give Codex an out path inside WSL (`/tmp/kinemara-<random>.txt`, read back with `cat` in the same bash call after the CLI exits); stdin = prompt; reply = out file for Codex else stdout, trimmed. Errors (502): non-zero exit → `"<Label> failed: <last 3 stderr lines>"`; empty reply → `"<Label> gave an empty reply"`; timeout → 504 `"<Label> did not answer within <n> s"`.
  - `pub async fn models(at: &Located, cli: Cli) -> Vec<String>`: ClaudeCode `["sonnet","opus","haiku"]`; Codex a short list confirmed from `codex --help`/its docs at build time (free text still allowed); Opencode non-empty stdout lines of `opencode models`.

- [ ] **Step 1: Write failing tests:** `args_claude_has_no_tools` (`--tools` followed by `""`, has `-p`); `args_codex_read_only` (contains `read-only`, last arg `-`); `flatten_orders_roles`; `ask_returns_stdout` (script `cat >/dev/null; echo hi` → "hi"); `ask_reports_stderr_on_failure` (script `echo 'Please log in' >&2; exit 1` → message contains "Please log in"); `ask_empty_reply_is_error`; `ask_times_out` (script `sleep 5`, seconds 1 → status 504).
- [ ] **Step 2: Run** `~/.cargo/bin/cargo test agent::` → FAIL (module missing).
- [ ] **Step 3: Implement** per Interfaces: `util::tool_command`, `kill_on_drop(true)`, `tokio::time::timeout`.
- [ ] **Step 4: Run** → PASS; full suite PASS.
- [ ] **Step 5: Commit** `git add src/agent.rs src/main.rs src/util.rs && git commit -m "feat(ai): run Claude Code, Codex or opencode one-shot as a text-only provider"`

### Task 3: Wire presets into `ai.rs` and the page

**Files:**
- Modify: `src/ai.rs` (`save`, `complete`, `test_connection`, `models`, `speech_provider`/`speech`)
- Modify: `public/ai.html`
- Test: `src/ai_tests.rs`

**Interfaces:**
- Consumes: Task 2's `agent::{from_preset, locate, ask, models, flatten}`, `Cli::label`, `Located.wsl`.

- [ ] **Step 1: Write failing tests:** `cli_preset_saves_without_url_or_key` (POST settings `{"preset":"claude-code","base_url":"","chat_model":"sonnet"}` → 200; GET returns preset `claude-code`); `speech_same_as_cli_is_503` (preset codex, speech_preset same → the existing voiceover route returns 503 with "speech provider" in the message).
- [ ] **Step 2: Run** → FAIL ("Choose a provider").
- [ ] **Step 3: Implement:**
  - `save`: accept the three ids; for them skip `clean_url` and store `base_url` as "".
  - `complete`: CLI preset → `locate` (None → 503 `"<Label> was not found on Windows or in WSL. Install it and sign in, then test again."`) → `ask(.., &flatten(&messages), seconds)`.
  - `test_connection`: CLI → detail `"Connected to <Label> (<Windows|WSL>)."`.
  - `models`: CLI → `agent::models`.
  - `speech_provider`/`speech`: `"same"` with a CLI preset → 503 `"Voiceover and API captions need a speech provider; Claude Code, Codex and opencode are text only."`
- [ ] **Step 4: Page:** three `<option>`s after Custom; `isCli(p)`; for a CLI preset hide Base URL, API key, key notes and clear-key and drop `required` on base_url, and call `listModels()` right after Save; restore for other presets.
- [ ] **Step 5: Run** full `~/.cargo/bin/cargo test` → PASS.
- [ ] **Step 6: Commit** `git add src/ai.rs src/ai_tests.rs public/ai.html && git commit -m "feat(ai): Claude Code, Codex and opencode in the provider list"`

### Task 4: Live check on the user's PC, docs, release prep

**Files:**
- Modify: `public/help.html` (AI section: one paragraph on the three CLIs + WSL note), `README.md` (provider list)
- Modify: `Cargo.toml`, `packaging/windows/installer.nsi` (VERSION) → 0.2.8

- [ ] **Step 1:** Build Windows dist (`scripts/build-windows.sh`), copy to `C:\Users\Public\kinemara-test`, run on a free port with a scratch `KINEMARA_DATA` (`WSLENV=KINEMARA_DATA/w`); never touch the user's copy on 3003.
- [ ] **Step 2:** In Ego Lite: each of Claude Code, Codex, opencode → Save → model list shows → Test shows "Connected to … (WSL)"; one Ask AI edit with Claude Code on a test recording returns a valid edit. OpenRouter: type "dee" → List models keeps it and suggests DeepSeek ids; saving "dee" warns; Test names `"dee"` and the provider's reason.
- [ ] **Step 3:** Stop the test copy by its port's process id (Get-NetTCPConnection), not by image name.
- [ ] **Step 4:** Help + README + version bump; full test suite PASS.
- [ ] **Step 5: Commit** `git add public/help.html README.md Cargo.toml Cargo.lock packaging/windows/installer.nsi && git commit -m "release: v0.2.8"`. Tag and push only after the user says go.
