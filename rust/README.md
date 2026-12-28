# bobs

A board in your terminal for a team of AI agents, each running in its own harness: Claude Code, Antigravity, Hermes, Codex (via `codex-acp`), OpenCode, or any other Agent Client Protocol (ACP) program. They work side by side on chats and file-based jobs, and you see live what each one does.

> This is the `refactor` branch (`0.2.0-preview`). See [../docs/REFACTOR.md](../docs/REFACTOR.md) for how it differs from `0.1.0`.

- [Install](#install) · [Run](#run) · [What it can do](#what-it-can-do) · [Read this before you use it](#read-this-before-you-use-it) · [Not there yet](#not-there-yet)
- [docs/USING.md](docs/USING.md): every key, command, and setting
- [docs/HOW_IT_WORKS.md](docs/HOW_IT_WORKS.md): folders, files, locks, and harnesses
- [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md): common problems

## Install

**1. What you need.** Linux, git, a C linker, and Rust 1.91 or newer. `curl` is only needed if you turn on weather, local model server status, or OpenRouter balance.

| | |
|---|---|
| Fedora | `sudo dnf install git gcc` |
| Debian, Ubuntu | `sudo apt install git build-essential` |
| Arch | `sudo pacman -S git gcc` |
| Rust | from [rustup.rs](https://rustup.rs), then open a new terminal |

**2. Install it.** The outside libraries are in `vendor/`, so building needs no internet.

```sh
git clone -b refactor https://github.com/wortheydaniel/Counsel-of-Bobs.git
cd Counsel-of-Bobs/rust
./install.sh
```

This builds `bobs`, links `~/.local/bin/bobs` (refusing to overwrite another copy or install over an active `0.1.0` `bobs.service`/`bobs daemon`), and asks whether `bobs-watch.service` should start when you log in. Agents only answer messages while the watcher runs. `bobs service off` turns it off again.

If `bobs` isn't found after installing, add `~/.local/bin` to your `PATH` as the installer prints.

**3. Check it.** `bobs doctor` checks your folder, settings, configured agents, and optional tools (missing harnesses you don't use are listed as optional, not errors).

**4. Have at least one agent.** Any mix will do:

| Agent | Needs |
|---|---|
| Claude Code | `claude` installed and signed in |
| Antigravity | Google's Antigravity CLI: `agy` installed and signed in |
| Hermes | `hermes` installed (can connect to local servers like LM Studio, vLLM, Ollama, llama.cpp, or OpenRouter) |
| Codex | `codex-acp` (`npm install -g @agentclientprotocol/codex-acp`) |
| OpenCode | `opencode` installed |
| Any other ACP agent | Its command, entered as `["program", "args..."]` |

## Run

```sh
bobs
```

On a fresh start (no `settings.json`), `bobs` creates `~/bobs` (or `$BOBS_HOME`, mode `0700`) with built-in prompts and templates, and opens directly on the **Add a Card** screen. Pick an installed harness (or type a custom ACP command). The first agent you add leads; `lead` in `settings.json` is optional.

Nothing contacts the internet unless you configure it:
- **Weather** is off unless `"weather"` is set in `settings.json` (Celsius by default; Fahrenheit for US locales).
- **Local model server** is polled only when `"model_server"` is set.
- **OpenRouter balance** is polled only when an OpenRouter key is configured.
- **Antigravity quota** is polled only when an agent uses `agy` and `agy` is installed.

**To update:** `git pull`, then `./install.sh`. An idle watcher and board restart automatically when the binary or `settings.json` changes.

**To remove it:** `./install.sh --remove` (refuses while an agent is working). Your data in `~/bobs` (or `$BOBS_HOME`) stays for you to keep or delete.

## What it can do

- **Any ACP harness plus Claude Code**, managed from the board (`a` to add, `r` to remove, `s` to edit model/effort/lead/reviewer).
- **Per-agent chats and group chat.** In the group chat, helpers answer in parallel (staying quiet on `PASS`) and the lead responds last. `/new` starts a fresh conversation; `c` archives the chat to `dashboard/chat/archive/`.
- **File-based jobs** (`<agent>/jobs/<job>/task.txt`), resumable across crashes and pauses (`-`), with exit codes `0` done, `2` paused, `3` blocked.
- **Interactive approvals and mid-run steering.** ACP permission prompts show in chat and `NEEDS YOU` (one-shot plain `yes` only; defaults to `no` after 4 minutes). Mid-job messages steer immediately on harnesses supporting `/steer`, or interrupt cleanly between steps.
- **`/stop` brake.** Stops one agent or everyone mid-turn.
- **Review jobs.** `bobs review <job>` builds a checklist listing all non-hidden files in `work/` (skipping `target`, `node_modules`, `__pycache__`, `vendor`, and `progress.md`).
- **Self-tidying team lessons.** `LESSON:` / `LESSON(<agent>):` lines from job reports collect in `notes/inbox.md`, get merged by the reviewer into `notes/LESSONS.md` (max 25 active, stale after 45 days).
- **Live thinking pane (`t` at 180+ columns)**, per-card stats (`CPU`/`RAM` only for processes started by this `bobs`), and **NVIDIA/AMD/Intel GPU** telemetry.
- **External status cards.** Any script can report onto the board with `bobs stat <name> <STATE> ...`.
- **Plain-text snapshot.** `bobs --once`.

## Read this before you use it

**There is no built-in sandbox in this version.** Containment depends entirely on each harness:

| Agent | Can change | Can read |
|---|---|---|
| Claude Code | **Whatever you can: not sandboxed** | Whatever you can |
| Hermes | **Whatever you can: not sandboxed** (unless you sandbox it yourself) | Whatever you can |
| Antigravity (`agy acp --sandbox`) | Its job folder and `work_folder` (if set), plus what `agy`'s own sandbox allows | What `agy`'s sandbox allows |
| Codex (`codex-acp`) / OpenCode / custom ACP | Whatever that harness allows | Whatever that harness allows |

- Claude Code runs without interactive permission prompts (`--permission-prompts none`). For ACP harnesses, `approve` defaults to `ask` (one-shot `yes` in chat, `no` after 4 minutes), or can be set to `yes` or `no` per agent.
- Harnesses use your own accounts and send data to whichever provider you configured in that harness. `bobs` itself does not forward prompts to any API.
- Standing rules (`rules/*.md`) and team lessons (`notes/LESSONS.md`) are included in every job prompt. Review them occasionally if untrusted output could reach a lesson.
- Built-in files (`watcher_prompt.md`, `TEAM.md`, `templates/`, `rules/README.md`) are replaced when `bobs` updates. Put your own notes in `private/` and other `.md` files in `rules/`.
- `skills/` in the repo is not read by this version; skills belong to each harness.

## Not there yet

- Built-in sandboxing (bubblewrap).
- Direct local model servers or OpenRouter without a harness.
- Multiple isolated projects.
- Automated multi-step job planning and failover.
- Shared skills loading or per-project structured memory.
- Native Codex support without `codex-acp`.
- Sharing models with other people.
- Linux only.

## Working on it

- `./check.sh` runs `bash -n install.sh`, `cargo fmt --check`, `cargo clippy --all-targets --locked --offline -- -D warnings`, and `cargo test --all-targets --locked --offline`. Everything is pure Rust (plus small shell stubs for fake CLIs); no Python is needed.
- Single crate in `src/` with only two direct external dependencies: `serde_json` and `libc`. `tests/packages.rs` checks `Cargo.lock` against `tests/approved-packages.txt`.
- Format with `rustfmt.toml` (`max_width = 140`, `use_small_heuristics = "Max"`).
- `examples/fake_acp.rs` is the test ACP harness used by `src/harness/acp.rs` and `tests/program.rs`.

Update [docs/USING.md](docs/USING.md) when you change a key, command, or setting, and `HELP` in `src/main.rs`.
