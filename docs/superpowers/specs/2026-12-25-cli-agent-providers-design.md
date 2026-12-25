# Coding-agent CLIs as AI providers, plus model picker fixes (v0.2.8)

## Why
The user wants to work inside Kinemara and have its AI features (Ask AI edits, Create video, the connection
test) run through the coding agent they already pay for: Claude Code, Codex or opencode. No OpenRouter key,
no per-call cost. (Assumed reason, stated to the user; not contradicted.)

## Goals
- Three new entries in the AI page's Provider list: Claude Code, Codex, opencode.
- Each runs its CLI in one-shot, text-only mode: prompt in, reply text out. No tools, no file edits, no
  session kept.
- The Chat model box lists that CLI's models (Claude Code: sonnet, opus, haiku; Codex: a short fixed list
  plus free text; opencode: output of `opencode models`).
- Works when the CLI is on the Windows PATH, and falls back to `wsl.exe -e bash -lc` when it is only
  installed in WSL (the user's own PC: all three are WSL-only). Linux build: plain PATH.
- Test connection says which program was found and where (Windows or WSL), or how to install it.

## Model picker fixes (same release)
Found on the user's PC: saved chat model "dee" (not a model), so every AI call failed with a vague error.
- Load the model list when the page opens if a key is saved (today only Ollama does this).
- List models keeps typed text when it is part of any model id (it currently wipes it).
- Saving a model that is not in a loaded list shows a warning in the status line (still saves: custom
  providers may accept ids they do not list).
- Provider errors (non-401/403) include the model name and the provider's own message, trimmed.

## Non-goals
- Speech (captions, voiceover): the CLIs are text-only; whisper.cpp / ElevenLabs settings stay as they are.
- Agents driving Kinemara (an MCP server or CLI for Kinemara). Possible later, separate design.
- A free-form "type your own command" provider.

## Anti-goals
- The CLI must never be able to change files or run commands from a Kinemara prompt.
- No API key or login is read, stored or shown by Kinemara for these providers: the CLI uses its own login.

## Approaches considered
1. **Built-in presets per CLI (picked by the user on Claude's recommendation).** Fixed, tested command
   lines; model list per CLI; one-click choice. Cost: recipes to update if a CLI changes its flags.
2. Generic "Command" provider with a typed template. Flexible, but easy to get wrong and no model list.
3. External OpenAI-compatible bridge program + existing Custom provider. No Kinemara AI changes, but every
   user installs and runs a second program.

## Design
- `ai.rs`: presets `claude-code`, `codex`, `opencode` take a CLI path in `complete()` instead of HTTP. The
  chat messages are flattened to one prompt (system text first) and sent on **stdin** (no prompt in argv:
  length limits and quoting on Windows). Reply is stdout, trimmed; non-zero exit -> error with the last
  stderr lines.
- Command lines (builder verifies each against the installed version):
  - Claude Code: `claude -p --model <m> --output-format text` with all tools disallowed.
  - Codex: `codex exec --model <m> --sandbox read-only --skip-git-repo-check --ephemeral -o <tmpfile> -`
    (reply read from the -o file).
  - opencode: `opencode run --model <m>` reading the prompt from stdin.
  - Each runs in an empty temp folder, so no project files are in reach.
- Finding the program: Windows PATH -> `wsl.exe -e bash -lc 'command -v <cli>'` -> not found. Result cached
  per run of the app. Base URL and key fields are hidden for these presets.
- Timeouts: same seconds as the HTTP path; the child process is killed on timeout.
- `models()`: fixed lists for Claude Code and Codex; `opencode models` output for opencode.

## Left to the builder
- Exact flag spelling per CLI version; prompt flattening format; how the WSL bash login loads PATH
  (`-lc` vs `-ic`); tests with a fake CLI script on PATH.
