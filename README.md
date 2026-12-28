# Counsel of Bobs

> **This branch is a refactor, and a possible next version of bobs (`0.2.0-preview`).** It's here to look at, try and talk about. It isn't merged, and `main` is still bobs as it is.

## What's different from bobs today

- **Any agent program can be a card.** bobs no longer runs models itself. It starts the programs you already use: Claude Code, Hermes, Antigravity, Codex, OpenCode, or anything else that speaks the Agent Client Protocol.
- **Agents can ask you first.** If one wants to do something risky, the question shows up in its chat, and you answer yes or no. (Claude Code is the exception: it works without asking, as in bobs today.)
- **You can talk to an agent while it works,** and `/stop` ends what one of them, or everyone, is doing.
- **You see more:** a live thinking pane, stats on each card, time left, and what's left of your quota or credit.
- **Nothing is cut off for taking long.** Agents that go in circles or go silent are noticed instead.
- **It's smaller:** about a third less code, one crate and two outside libraries, and everything is kept in plain files in `~/bobs`.

**What it doesn't have:** the sandbox, models without an agent program around them, more than one project, jobs planned in steps, shared skills, project memory and the guide. That's a lot, so this isn't simply a better bobs. [docs/REFACTOR.md](docs/REFACTOR.md) has the whole list, both ways, and what has to be decided before it could replace today's version.

## What could come next

This branch has no projects, shared skills or project memory. Bobs on `main` has them, but not what's new here. There are two ways to get both into one version. **Nothing is decided or built yet,** and the sizes are estimates, with tests.

| | A: build on this branch | B: build on bobs as it is on `main` |
|---|---|---|
| **To build** | projects, then skills, then project memory: about 5,200 lines | the best parts of this branch, on top of [#22](https://github.com/wortheydaniel/Counsel-of-Bobs/pull/22): about 2,200 lines |
| **You'd lose** | the sandbox, models without an agent program around them, the guide, jobs planned in steps | nothing that bobs has now |
| **You'd get** | a simpler program: no background server, plain files, about a quarter less code than B | today's screens and background server, with agents that can ask you, messages while they work, card stats, quota, and no hard time limits |

**Suggestion: B.** It's less than half the work, and nobody loses anything they use now. A is the better choice only if the simpler design is worth more than that.

[docs/NEXT_STEPS.md](docs/NEXT_STEPS.md) has the steps for each, and what to decide.

## What it is

A board in your terminal for a team of AI agents, each running in its own harness: Claude Code, Antigravity, Hermes, Codex (via `codex-acp`), OpenCode, or any other Agent Client Protocol (ACP) program. One of them leads: you write to the board, and it answers or hands out file-based jobs while you watch live what each agent does.

- **Any ACP harness** plugs in with one entry in `settings.json` or through the add-card screen (`a`)
- **Single private folder** at `~/bobs` (or `$BOBS_HOME`), created on first start with built-in prompts and templates
- **Interactive approvals and mid-run steering** for ACP harnesses, plus `/stop` for one agent or everyone
- **Team lessons** harvested from job reports, merged by the reviewer, and capped at 25 active items
- **Live monitoring** with a thinking pane (`t`), per-card stats, GPU monitoring (NVIDIA/AMD/Intel), local model server status, and optional weather, Antigravity quota, and OpenRouter balance

```sh
git clone -b refactor https://github.com/wortheydaniel/Counsel-of-Bobs.git
cd Counsel-of-Bobs/rust
./install.sh
bobs
```

You need Linux, a C linker, and Rust 1.91 or newer. **[The install steps](rust/README.md#install)** have the details, and **[what each agent can reach](rust/README.md#read-this-before-you-use-it)** is worth reading before you start — this version does **not** include a built-in sandbox.

| | |
|---|---|
| [docs/REFACTOR.md](docs/REFACTOR.md) | what this branch changes, what's gone, and how it compares to current `bobs` |
| [docs/NEXT_STEPS.md](docs/NEXT_STEPS.md) | two ways to go from here, how big each one is, and what to decide |
| [rust/README.md](rust/README.md) | installing, a first run, what it can do, and what it can't yet |
| [rust/docs/USING.md](rust/docs/USING.md) | every key, command, and setting |
| [rust/docs/HOW_IT_WORKS.md](rust/docs/HOW_IT_WORKS.md) | files, locks, watcher, and harnesses |
| [rust/docs/TROUBLESHOOTING.md](rust/docs/TROUBLESHOOTING.md) | common problems and fixes |
| [docs/LATER.md](docs/LATER.md) | decisions, and what might change |
| [CONTRIBUTING.md](CONTRIBUTING.md) | working on it |
| [`skills/`](skills/) | kept from the previous version; this branch doesn't load it (skills belong to each harness) |
| [`extras/game-guard/`](extras/game-guard/) | closes LM Studio (Flatpak) while you play a game |
