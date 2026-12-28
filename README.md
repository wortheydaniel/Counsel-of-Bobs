# Counsel of Bobs

A board in your terminal for a team of AI agents that work on your projects: models on your own hardware or at OpenRouter, Claude Code, Codex, Google's Antigravity, and any other agent that speaks the Agent Client Protocol. One of them leads: you say what you want, and it does the work, or plans it, hands out the steps and has the result checked. You see live what each one does.

- **Projects** with their own chats, jobs and roles, and a **memory** that all agents in it share
- **A guide**, if you want one: say what you want to work on, and it sets the project up with you
- **Jobs** that are planned, done, reviewed and fixed, and that go on after a crash
- **Skills** that all agents can use, in every project
- **A sandbox** for your own models and those at OpenRouter. The other agents use your own accounts, and those are never shared

```sh
git clone https://github.com/jacob-moore22/Counsel-of-Bobs.git
cd Counsel-of-Bobs/rust
./install.sh
bobs
```

You need Linux, bubblewrap, a C linker and Rust. **[The install steps](rust/README.md#install)** have the details, and [what each agent can reach](rust/README.md#read-this-before-you-use-it) is worth reading before you start.

| | |
|---|---|
| [rust/README.md](rust/README.md) | installing, a first run, what it can do and what it can't yet |
| [rust/docs/USING.md](rust/docs/USING.md) | every key, command and setting |
| [docs/LATER.md](docs/LATER.md) | decisions, and what might change |
| [CONTRIBUTING.md](CONTRIBUTING.md) | working on it |
| [`skills/`](skills/) | the shared skills |
| [`extras/game-guard/`](extras/game-guard/) | closes LM Studio (Flatpak) while you play a game |

## If you used the Python version

It's no longer in this repo. The Rust version can't yet lend models to friends, use command-line agents that don't speak the [Agent Client Protocol](rust/docs/USING.md#any-other-agent), or use APIs that need a key, other than OpenRouter. If you need one of those, stay on the Python version for now: its last commit here is `ec2fb71`.

To move over:

1. **Before you update that copy,** run `bash install.sh --remove` in it. That stops its background program. Your cards, chats and jobs stay in the folder.
2. Update, and install the Rust version as above.
3. In a project's folder, run `bobs import` followed by the folder of your Python copy. [What comes over](rust/docs/USING.md#coming-from-the-python-version)

If you've updated already, stop it with `systemctl --user disable --now agents-watch`, and delete `~/.local/bin/agents` and `~/.config/systemd/user/agents-watch.service`.
