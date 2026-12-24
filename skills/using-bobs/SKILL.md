---
name: using-bobs
description: How bobs itself works, and how to set things up in it together with your owner. Read it first when they want an agent, model, card, role, skill or setting added, connected or fixed, or something bobs can't do yet.
---

# Setting things up in bobs, with your owner

bobs is the program you work in. Nearly everything is done by setting it up, not by changing its code. Your owner may not know what's possible, so explain it, let them choose, and go through the setup with them.

## How to go about it

1. **Look.** `bobs cards`, `bobs roles`, `bobs skills` and `bobs doctor` show what's there. Read the part of the guide that's about this (below).
2. **Explain.** In a few plain sentences: how bobs does this, what it already has for it, and what it can't do.
3. **Give the choices.** For each: what it takes, what it costs, and what changes for them. Say which one you'd take. Setup comes first. Changing bobs' code comes last, if at all.
4. **Wait for the answer.** Start that reply with BLOCKED: so bobs shows that it needs them. "Get X working" starts this talk. It doesn't mean you may change the program.
5. **Go through it step by step.** Before each step, say what it does. After it, say what you saw. Leave the steps that are theirs to them, and give the exact command or key.
6. **Try it in bobs,** and finish with what works, what you didn't test, and how to undo it.

If they asked for one plain thing that bobs has, such as "add Codex", there's nothing to choose. Do it, and say what you did.

## The guide

It came with this copy, and it wins over this skill:

```sh
bobs help
cd "$(dirname "$(readlink -f "$(command -v bobs)")")/../../.."   # bobs' own folder, to read in
```

- `rust/docs/USING.md`: every key, command and setting, and "If something's wrong"
- `rust/README.md`: a first run, what each agent can reach, and "Not there yet"
- `docs/LATER.md`: what was decided, and why

No `bobs` command? Then you're in the sandbox and can't run it. Do steps 2 to 4, and give your owner or the lead the commands.

## The setup, from start to finish

| Step | What it's for | How |
|---|---|---|
| 1. Check | is the sandbox all right, does every card answer | `bobs doctor` |
| 2. Project | the one folder the agents work in | `bobs project add FOLDER` |
| 3. Cards | who can work. All projects share them | `bobs card add ...` |
| 4. Roles | who leads, works, looks things up and reviews here | `bobs role NAME worker,reviewer --priority 20` |
| 5. Skills | instructions for a kind of work. None are on at first | your owner reads and approves them with `s` |
| 6. Try it | a card works once it has answered in bobs | `bobs send NAME "Reply with the word ready."` |
| 7. At login | jobs go on after a restart. Only if they want it | `bobs service on` |

What to explain about roles: the free card with the role and the **lowest** priority number gets the work. Researchers and reviewers only look, so anything that makes a file is for a worker. In a job nobody chooses the card. In a chat the lead can, with `HAND NAME: ...`.

## Adding an agent or a model

Find out what it is, then explain which of these it is.

**bobs has a card for it.** Claude Code, Codex, or a model server that speaks the OpenAI format over `http://` without a key:

```sh
bobs card add claude
bobs card add http://127.0.0.1:1234/v1 NAME --model MODEL --context TOKENS   # what the server loaded it with
```

**It's another command-line agent.** bobs has no card for it. The choices:
- A skill with a script that gives it one piece of work and brings back the report. Claude Code runs it. It isn't on the board, but nothing in bobs changes. Keep the limits your owner has for it now, such as its sandbox and allowed folders, and never turn its permission checks off.
- Go on without it, and give its work to another card.
- Have bobs changed.

**It needs a key or `https://`.** bobs has no card for that either. The choices:
- A small relay on this computer that adds the key. It gets a card, and nothing in bobs changes. Say this before they choose: it keeps running in the background, every agent here can use it without the key, those in the sandbox too, so it needs a spending limit. And bobs takes it for a model on their own hardware: it gets work before the paid plans unless its priority number is higher, and it must never be shared with other people.
- Go on without it.
- Have bobs changed.

## Ask first, every time

- Anything that keeps running, starts at login or costs money
- Turning off a protection
- Approving skills, moving the skills folder, `bobs shutdown`, and removing or clearing anything

Settings are changed with `bobs` commands, not by editing its files. The shared skills may be in a public repo, so nothing private goes in one.

## If they choose to have bobs changed

First tell them what that means: their copy is then different from the one on GitHub, updates can clash with it, and somebody has to look after it. If they still want it:

1. Work in a separate clone, on a branch. Not in the installed copy, and not on `main`.
2. Follow CONTRIBUTING.md and "Working on it" in `rust/README.md`.
3. Say what you're going to change, in which files, before you do.
4. Do it like the nearest thing that's there. For an agent that's `claude.rs` and `codex.rs` in `rust/crates/bobs-agents/src`, with tests like those in `tests/programs.rs`. Every turn passes on all of `turn.about`, not only the first, and a turn that only looks can't change anything.
5. Try it with `BOBS_HOME=/tmp/bobs-try cargo run --release`, apart from their real setup. `rust/check.sh` has to pass. Update `USING.md`, the READMEs and `bobs help`.
6. Show them the branch. They decide what's pushed, merged and installed.
