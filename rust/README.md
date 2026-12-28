# bobs

A board in your terminal for AI agents that work on your projects: models on your own hardware or at OpenRouter, Claude Code, Codex, Google's Antigravity, and any other agent that speaks the Agent Client Protocol. They work side by side, hand work to each other, and you see live what each one does.

It replaces the Python version. If you used that one, [move over](../README.md#if-you-used-the-python-version) first.

- [Install](#install) · [Run](#run) · [What it can do](#what-it-can-do) · [Read this before you use it](#read-this-before-you-use-it) · [Not there yet](#not-there-yet)
- [docs/USING.md](docs/USING.md): every key, command and setting

## Install

**1. What you need.** Linux, git, a C linker, bubblewrap (the sandbox) and Rust 1.91 or newer.

| | |
|---|---|
| Fedora | `sudo dnf install git gcc bubblewrap` |
| Debian, Ubuntu | `sudo apt install git build-essential bubblewrap` |
| Rust | from [rustup.rs](https://rustup.rs), then open a new terminal |

**2. Install it.** The outside libraries are in the repo, so building needs no internet.

```sh
git clone https://github.com/jacob-moore22/Counsel-of-Bobs.git
cd Counsel-of-Bobs/rust
./install.sh
```

This builds bobs, makes the `bobs` command work from any folder, and asks if bobs should start when you log in. If you say yes, a job that was cut off by a crash or a restart goes on by itself. `bobs service off` turns that off again.

If `bobs` isn't found after that, the installer says what to add to your `PATH`. To do it by hand instead, run `cargo build --release` and use `./target/release/bobs`.

**3. Check it.** `bobs doctor` tests the sandbox and every card you've added, and finds projects whose folder is gone.

**4. Have at least one agent.** Any mix will do:

| Agent | Needs |
|---|---|
| A model of your own | A running server that speaks the OpenAI format over `http://`, such as vLLM, LM Studio, Ollama or llama.cpp, with a model that can call tools. No key: servers that ask for one don't work yet |
| Claude Code | `claude` installed and signed in |
| Codex | `codex` installed and signed in. The one inside the ChatGPT desktop app is found too |
| Antigravity | Google's Antigravity CLI: `agy` installed and signed in. Run `agy` once by itself to sign in |
| Any other agent | one that speaks the [Agent Client Protocol](https://agentclientprotocol.com), installed and working by itself. [How to add it](docs/USING.md#any-other-agent) |
| A model at OpenRouter | `curl`, which most systems have, and [your key](docs/USING.md#openrouter). It costs credits, so give the key a limit there |

On Ubuntu, the sandbox may not start, because Ubuntu limits what bubblewrap needs (`doctor` then says it can't start). Our automatic checks turn that limit off with `sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0`. It's a protection for your whole computer, so decide for yourself whether you want that.

## Run

```sh
bobs
```

Press `g` if you'd rather tell an agent what you want to work on and have it [set up a project with you](docs/USING.md#the-guide). To do it yourself:

1. Start it in your project's folder and press Enter on **Use this folder**. Or choose **Open an existing folder** and find your project, or **Make a new folder**. A project you have in git is best, because then you can undo anything.
2. The board shows the agents and models it found on this computer. Press Enter on each one you want, then Esc. For another server, choose the last row and type or paste its address.
3. Choose which skills the agents should use in this project, then Esc. None are on at first.
4. Pick a card with the arrow keys, press Enter and write to it. `p` shows live what everyone is doing.

The first card you add is the lead. `q` closes the board and the work goes on; `bobs shutdown` stops everything.

**From the Python version:** `bobs import FOLDER` brings over projects, cards, roles, lessons and history. It asks about each and [changes nothing there](docs/USING.md#coming-from-the-python-version).

**To update:** `git pull`, then `./install.sh`. The next `bobs` replaces the old background program once it's idle.

**To remove it:** `./install.sh --remove`, then delete what you don't want to keep: `~/.config/bobs` (settings), `~/.local/share/bobs` (chats and history) and this folder. Your projects stay as they are.

## What it can do

- **A guide** (`g`), if you want one. You say what you want to work on, and it suggests the project, agents and skills for bobs to set up and start.
- **Projects.** Each folder you add has its own chats, history, roles and list of switched-on cards. Several can work at once.
- **A chat with each card**, which it remembers until you clear it.
- **The Everyone chat.** All cards answer at the same time. The lead does what you ask for, or hands it out.
- **Another model for a card** (`w`), whenever you like. It picks from what the agent or server offers, and the chat goes on.
- **Roles and priority**, for each project (`e`). There's one lead. The others can be worker, researcher and reviewer in any mix.
- **Handing out work.** The lead gives work to a role, and the free card with the lowest priority number gets it. If that card fails, the next one takes over. Nobody reviews their own work if someone else can.
- **Jobs** (`j`), for work with several parts. The lead makes a plan, the cards do its steps, a card that didn't do the work reviews it, and mistakes go back to be fixed. If something isn't clear, it asks you. A job survives a crash and goes on where it was.
- **A memory for each project** (`m`). What one agent learns or you explain, the others know next time. It's kept as plain files in the project, and you can read and change all of it.
- **Skills that all agents share**, in every project (`s`). Agents pick the ones that fit, and can make new ones, which you read and approve. You choose which are on when you start a project.
- **Live activity** (`p`). What each agent is doing, its commands and their output as they run, and tokens per second.
- **Safe side by side.** Only one agent changes a project at a time. Others can look and answer meanwhile.
- **A sandbox for your own models and those at OpenRouter.** They can change the project and nothing else.
- **Work goes on without the board**, and the history survives a crash.
- **All of it from the command line** too: `bobs send qwen "Fix the failing test"`.

## Read this before you use it

What each kind of agent can reach:

| Agent | Can change | Can read |
|---|---|---|
| Your own model | its project | its project, `.env` files too, and installed programs. Not the rest of your home folder. It has internet |
| A model at OpenRouter | the same as your own model, in the same sandbox | the same |
| Codex | its project, in Codex's own sandbox | what Codex allows |
| Antigravity | its project, in its own sandbox, plus temporary files and caches. It can't change anything in `.git`, so it can't stage or commit | what you can, except places with keys and logins, such as `~/.ssh` and `~/.aws`. Its commands have no internet, but it can search the web |
| Claude Code | **whatever you can: it isn't in a sandbox** | whatever you can |
| Any other agent | **whatever you set it up for.** bobs can't keep it from anything, also not when it should [only look](docs/USING.md#any-other-agent) | the same |

- Agents run commands and change files without asking first.
- Claude Code, Codex and Antigravity use your own accounts, and send what they work on to those companies. Any other agent sends it wherever you set it up to. A model at OpenRouter sends it to OpenRouter and the provider that runs the model. You choose [what providers may do with it](docs/USING.md#who-gets-your-work). If you don't, it only goes to those that OpenRouter counts as keeping nothing. Your own models don't.
- Google [allows other programs to run `agy`](https://antigravity.google/docs/faq), but not to use its login themselves or to share an account. bobs only starts `agy`. Terms change, so look at them now and then.
- A skill steers every agent that reads it, and Claude Code runs a skill's scripts with your permissions. So read one before you approve it. Skills are stored in `skills/` in this repo: **once you push it, anyone who can see the repo can read them**.
- What agents remember goes to every agent in that project, Claude Code too. A model of your own could pick up something bad from the internet and write it there, so look at the memory (`m`) now and then.
- Git hooks and settings are protected from Antigravity, your own models and those at OpenRouter in repos that exist when a run starts. You get a note if a model in bobs' sandbox makes a new repo, but not if Antigravity does.
- Antigravity starts the hooks and servers that it finds in a project's `.agents`, `.agent`, `_agents` and `_agent`, and those aren't in its sandbox. So neither it nor a model in bobs' sandbox can write there, or in the project's memory (`.bobs`). bobs doesn't stop Codex, Claude Code and agents that you added yourself from doing that. If hooks of yours run a script from somewhere else in the project, they can still change that script.
- Those five folders are always there while Antigravity or a model in bobs' sandbox works in a project. The ones that bobs made go away after that if they're empty. So a tool that wants an empty folder can't use a new project's own folder then, and an agent that switches to another git branch can't update what's in them.

## Not there yet

- Sharing models with other people.
- Model servers and paid APIs that need a key or `https://`, other than OpenRouter.
- Command-line agents that don't speak the Agent Client Protocol.
- Linux only, because of the sandbox.

Codex sends whole messages, so its text doesn't appear word by word. Claude Code and Antigravity show a command's output when the command ends, and Antigravity doesn't show its thinking.

## Working on it

- `./check.sh` runs what the automatic checks on GitHub run: formatting, lints and tests, with pretend models. It works offline and needs no accounts.
- Each crate in `crates/` has one job, listed below. What it may depend on is in `crates/bobs/tests/architecture.rs`, and a test enforces it.
- Outside libraries are `serde`, `serde_json`, `libc`, `ed25519-dalek` and `sha2`, plus what those need, all in `vendor/`. Adding another is a decision for the owner.
- A background program, the daemon, owns all state. The board and the commands talk to it over a Unix socket that only you can open. Everything an agent does is an event, which is stored and sent to whoever is watching.

| Crate | Its job |
|---|---|
| `bobs` | the program: commands, the daemon's socket, `doctor`, `service` and `import` |
| `bobs-tui` | the board. It only talks to the daemon |
| `bobs-engine` | projects, cards, chats, jobs, handing out work, and the prompts |
| `bobs-agents` | runs the agents: our own loop for models on a server or at OpenRouter, Claude Code, Codex, Antigravity, and others over the Agent Client Protocol |
| `bobs-models` | streams answers from model servers |
| `bobs-http` | a small HTTP client and server |
| `bobs-sandbox` | runs commands in bubblewrap |
| `bobs-memory` | a project's memory |
| `bobs-skills` | the shared skills, and approving them |
| `bobs-store` | the files that everything is kept in |
| `bobs-proto` | the types that the others share |
| `bobs-ledger`, `bobs-net` | still empty: they're for sharing models with other people |

Update [docs/USING.md](docs/USING.md) when you change a key, a command or a setting, and `bobs help` in `crates/bobs/src/commands.rs`.
