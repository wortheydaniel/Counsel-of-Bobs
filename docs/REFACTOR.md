# Refactor proposal (`0.2.0-preview`)

This `refactor` branch proposes a simpler, harness-first architecture for `bobs`. It is **not merged** and is not a drop-in replacement for the current version (`0.1.0`).

Instead of running its own tool-calling loop, HTTP client, bubblewrap sandbox, multi-project daemon, shared skills, and per-project memory, this version drives external harnesses directly: Claude Code (`claude -p`) and any program that speaks the Agent Client Protocol (ACP), such as Hermes, Antigravity (`agy`), `codex-acp`, or OpenCode.

## Biggest changes compared to `bobs` today

1. **Any ACP harness works out of the box.** Add Hermes, Antigravity, `codex-acp`, OpenCode, or a custom ACP command in `settings.json` or through the add-card screen (`a`). Harnesses supply their own tools, skills, plugins, and conversation storage.
2. **Interactive permission prompts in chat.** When an ACP harness asks `session/request_permission`, the question appears in that agent's chat and under `NEEDS YOU`. Only a plain one-shot `yes` approves (never `allow_always`); unanswered prompts default to `no` after 4 minutes. Configurable per agent with `approve: ask | yes | no`.
3. **Mid-run steering and `/stop`.** Messages sent during a running job steer immediately on harnesses supporting `/steer` (such as Hermes) or interrupt cleanly between steps on others. `/stop` cancels one agent or everyone mid-turn, leaving jobs resumable with `-`.
4. **Simpler single-crate flat-file design.** One crate (`bobs`), two direct external dependencies (`serde_json`, `libc`, 12 packages total in `Cargo.lock` vs 39 unique external crates before). Board, watcher, and jobs share plain files under `~/bobs` (or `$BOBS_HOME`), coordinated with file locks. Any script can report a card with `bobs stat`.
5. **Richer live monitoring on the board.** Toggleable thinking pane (`t` at 180+ columns), per-card stats (readiness/quota/balance, context used, today's work, last reply, recent jobs), job ETAs, and header status for NVIDIA/AMD/Intel GPUs, local model server (says "LM Studio" only when `/api/v0/models` responds), Antigravity quota, OpenRouter balance, and optional weather (off unless `weather` is set; Celsius unless the locale is US).
6. **Self-tidying team lessons and `bobs review`.** `LESSON:` / `LESSON(<agent>):` lines from job reports collect in `notes/inbox.md`, are merged by the reviewer (capped at 25 active items, stale after 45 days), and `bobs review <job>` generates a generic review job listing all non-hidden files in `work/` (skipping `target`, `node_modules`, `__pycache__`, `vendor`, and `progress.md`).
7. **Watchers instead of hard time or token caps.** Runs have no default time or token cap. Repeated text, 12 identical tool-call/output pairs, or 60 minutes of silence stop stuck work (stopping as `BLOCKED` after three strikes).
8. **Byte-preserving settings editor and clean upgrades.** The settings screen (`s`) edits `model`, `effort`, `lead`, and `reviewer` without reformatting `settings.json` (saving `settings.json.bak` at mode `0600`). Built-in prompts and templates refresh automatically on update while leaving `settings.json`, `private/`, and your `rules/*.md` untouched.

## What's gone compared to `bobs` today (worst first)

1. **Built-in bubblewrap sandbox and `agy` credential denies.** `bobs` no longer isolates local/OpenRouter models or protects `.git/hooks`, `.git/config`, `.bobs`, or agent hook directories. `claude` and `hermes` run directly with your permissions; containment is left entirely to each harness.
2. **Direct local model servers and OpenRouter without a harness.** The built-in tool loop, HTTP client, and OpenRouter client are gone. Using a local server (vLLM, LM Studio, Ollama, llama.cpp) or OpenRouter requires a harness (such as Hermes).
3. **OpenRouter privacy flags and key hygiene.** No `--keep-nothing` / `--may-keep` / `--may-train` / `--providers`, no safety-retention warning, no hidden `bobs key openrouter` prompt, and no secret scanner/redaction.
4. **Multiple projects.** Everything shares one workspace folder (`~/bobs` or `$BOBS_HOME`), one team, one chat history, and one lesson list, with an optional `work_folder`. You lose `bobs project add/remove`, overlapping-project checks, and concurrent multi-project isolation.
5. **Automated multi-step job engine.** No JSON planner, no parallel-researcher/serial-worker DAG, no automatic fix loops, and no automatic failover between cards. Jobs are single-agent folders (`<agent>/jobs/<job>/task.txt`) started by the lead or user.
6. **Per-project roles, priorities, card toggles, and `HAND` dispatch.** Only one global `lead` (defaults to the first agent), one optional global `reviewer`, and free-text `role` strings.
7. **Shared skills system.** `skills/` stays in the repo for reference, but this version does not load, import, approve, or isolate skills. Skills belong to each harness.
8. **Per-project structured memory.** `.bobs/memory/*.md` (`fact`/`decision`/`convention`/`lesson`, `REMEMBER`/`FORGET`, pinning, secret refusal, relevance retrieval) is replaced by one flat team-wide `notes/LESSONS.md` (max 25 entries, from job reports).
9. **The Guide (`g`).** No conversational setup assistant.
10. **Native Codex support.** Requires the third-party `@agentclientprotocol/codex-acp` adapter instead of running `codex exec` directly.
11. **Live tool output streaming and tokens/sec.** Tool outputs appear in `<agent>_log.md` when finished; the thinking pane shows thoughts and step lines rather than live command stdout.
12. **Daemon socket, `events.jsonl` durability, and `BOBS_RUN` cleanup.** Uses polling and flat files (with atomic rename and `O_NOFOLLOW`, without `fsync` event indexing). Process attribution tracks `BOBS_ROOT`/`BOBS_AGENT` environment markers and descendants.
13. **XDG storage layout.** Runtime files live in `~/bobs` (or `$BOBS_HOME`) rather than `~/.config/bobs` and `~/.local/share/bobs`.
14. **Full CLI parity, desktop clipboard paste, and Python importer.** No CLI commands for cards/settings/projects/skills/memory/about/shutdown, no `wl-paste`/`xclip` integration, and no `bobs import`.
15. **Sandbox self-test in `bobs doctor` and crate boundary checks.** `tests/packages.rs` still enforces `Cargo.lock` against `tests/approved-packages.txt`, but there is only one crate and no bubblewrap self-test.
16. **Unused peer-sharing stubs (`bobs-ledger`, `bobs-net`).** Removed from this branch along with `ed25519-dalek` and `sha2`.

## What stays the same

- Linux-only, Rust 1.91+, edition 2024, offline vendored build support (`rust/.cargo/config.toml` and `rust/check.sh`).
- Strict dependency limit checked in tests (`tests/packages.rs` against `tests/approved-packages.txt`).
- `install.sh` options (`--login`, `--no-login`, `--remove`), Linux/non-root/no-overwrite checks, and interactive service prompt.
- `bobs doctor` and `bobs service [on|off]` (using `bobs-watch.service` instead of `bobs.service`).
- NVIDIA, AMD, and Intel GPU monitoring on Linux.
- `extras/game-guard/`, `skills/` (kept unreferenced), `docs/LATER.md`, and `CONTRIBUTING.md`.

## Trying it next to today's `bobs`

This branch uses `~/bobs` (or `$BOBS_HOME`) and `bobs-watch.service`, so its data and systemd unit do not overwrite `~/.config/bobs`, `~/.local/share/bobs`, or `bobs.service`.

However, both versions install `~/.local/bin/bobs` and share the same `bobs` command name. `rust/install.sh` refuses to overwrite another copy of `~/.local/bin/bobs` and refuses to install while `bobs.service` or `bobs daemon` is active. To try this branch safely without changing your existing setup, build it and run it directly with a separate `BOBS_HOME`:

```sh
git switch refactor
cd rust
cargo build --release --locked --offline
BOBS_HOME=/tmp/bobs-try ./target/release/bobs
```

Agents only answer while the watcher runs, so start that in a second terminal: `BOBS_HOME=/tmp/bobs-try ./target/release/bobs watch`.

## Decisions needed before this could replace `0.1.0`

1. **Sandboxing:** Is leaving containment to each harness acceptable, or should this branch add bubblewrap wrapping for harnesses without their own sandbox?
2. **Direct model servers & OpenRouter:** Should users always go through a harness like Hermes, or does `bobs` need a built-in OpenAI-compatible/OpenRouter loop again?
3. **Projects & planning:** Are a single workspace and file-based jobs enough, or should multi-project isolation and the automated planner come back?
4. **Storage layout:** Should runtime files stay in `~/bobs` (single folder) or move back to XDG (`~/.config/bobs` and `~/.local/share/bobs`)?
5. **CLI & migration:** How should existing `0.1.0` users migrate their configs/projects/chats, and how should CLI flag incompatibilities be handled?
