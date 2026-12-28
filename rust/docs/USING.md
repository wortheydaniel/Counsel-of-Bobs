# Using bobs

[Installing and a first run](../README.md) come first.

## The guide

There are two ways to start, and `g` in the list of projects switches between them, or `bobs mode guided` and `bobs mode bare`. Both make the same kind of project, and everything under this heading can also be done by hand.

- **Bare** is how bobs comes: a list of projects. You choose the folder, the agents, their roles and the skills yourself.
- **Guided:** next to the list, you tell an agent what you want to work on. It suggests all of that, bobs sets it up, and the lead gets started.

```
You: I want a small website for my garden. The texts are in ~/Documents/garden.
```

When it's set up, the project opens by itself, unless you're typing. You can also have something changed that's there already, such as "leave codex out of shop" or "let qwen lead the blog", or have an agent added that this computer has. Ask it which ones there are. If a model's server doesn't say how much context it has, the guide asks you. One that it doesn't find, or a model at [OpenRouter](#openrouter), you add yourself.

- **Who it is:** the card that leads new projects, which is the first one you added. If its model server is off, another card does it. Without any card, you pick one first.
- **What it does:** it suggests, bobs checks that and does it, and the chat says what came of it. The guide can't say yes for you, approve skills, remove a project or a card, change files or change a card's model. For that, there's `w` on the card.
- **What it can look at:** Claude Code and models on a server or at OpenRouter get no tools here, so nothing but what's in the chat. Codex and Antigravity always have some, so they could look at files, but not change any.
- **What it starts from:** what you don't mention is as in the project you used last.
- **When it needs your yes:** if a new project's folder has files in it, because the agents there can change them; if a card would be added; or if the team, the roles or the skills of a project that's there would change. bobs asks once, about all of it.
- **Your yes** can be `yes`, `y`, `ok`, `sure` or `go ahead`. If you answer something else, nothing is set up, and a later `yes` doesn't start it either. But it's kept as a draft, so you can just say what should be different, such as "use qwen, not claude". All of that is forgotten when bobs is restarted or you clear the chat, and switching the guide off turns a question into a draft.
- **What it costs:** the same as other messages to that card. With a card at OpenRouter, that's money each time.

With nothing typed, the arrow keys go to the list. Esc shows the other keys, and `t` goes back to the guide. From the command line: `bobs guide "I want a small website for my garden"`.

## Projects

A project is a folder that agents work in. `bobs` shows the list; `bobs` inside a project's folder opens that project. In another folder, **Use this folder** is selected, so Enter makes that one a project. It isn't offered for your home folder or one that overlaps with a project.

| Key | What it does |
|---|---|
| Up/Down, 1-9 | select |
| Enter | open |
| a | open an existing folder |
| n | make a new folder and start a project in it. Type a full path or one from `~`; anything else is made in the folder you started `bobs` in |
| s | [skills](#skills) |
| g | start with [the guide](#the-guide) or without it |
| r | take a project off the list. Its folder and history stay |
| q | quit |

In the folder browser, Enter goes into a folder, Left goes up, a letter jumps to a name and `/` lets you type or paste a path. **Use this folder** at the top makes it the project.

Your whole home folder can't be a project, nor can a folder that overlaps with another project or with bobs' own files.

## The board

| Key | What it does |
|---|---|
| Up/Down, 1-9, click | select a card |
| Enter | write to it |
| PgUp/PgDn, Home/End, wheel | scroll the chat. End follows the newest again |
| p | show or hide the activity window |
| x | stop the selected card. On Everyone: all that work for that chat |
| c | clear the chat. The agent forgets it; a copy stays in the history file |
| a | add cards, or switch them on and off for this project |
| e | roles and priority |
| w | swap the card's [model](#swapping-the-model) |
| j | [jobs](#jobs) |
| m | what the agents know about this project: its [memory](#memory) |
| s | [skills](#skills), and which are on in this project |
| l | make this card the lead |
| o | switch the card on or off in this project |
| r | remove the card from all projects |
| v | chat or cards, in a window under 100 columns |
| Esc | back to the projects |
| q | close the board. The work goes on |

The **SYSTEM** line at the top shows how busy the computer is:

- **RAM bobs** is what the board, the daemon, the agents and their commands use together. A model server isn't part of it. **all** is what everything on the computer uses, and the total.
- **GPU** shows the load and the graphics memory (used/total) of each card. With several cards they're numbered: NVIDIA's first in the order of `nvidia-smi`, then AMD's and Intel's. In a narrow window you get the loads and the memory added up. A small graphics chip built into the processor is left out when there are real cards.
- NVIDIA needs `nvidia-smi`, which comes with its driver. AMD and Intel need nothing extra. For Intel, the load is the time the card wasn't asleep, and its memory isn't shown, because the driver only tells that to programs with special rights. A `?` means the driver doesn't say.

**Paste** with Ctrl+V, Ctrl+Shift+V, a right click (what you copied) or a middle click (what you last selected). Ctrl+V and the mouse need `wl-clipboard` or `xclip`. **To copy** from the board, hold Shift while you select.

## Cards

Cards are shared by all projects. A new one is switched on everywhere until you switch it off.

You can also ask a card in its own chat, or the lead in the Everyone chat. Claude Code works with your rights, so it does it for you with the commands below, unless another agent is changing the project just then. The others tell you the key.

When you start a project or press `a`, bobs looks for `claude`, `codex`, `agy` (Antigravity), and model servers on ports 8001, 8000, 8002, 1234, 11434, 8080, 8081, 4000, 5000 and 30000 of this computer. It never searches other computers; for one of those, type its address. `127.0.0.1:8001` is enough, it fills in the rest.

If a server doesn't say how much context its model has, you're asked for it. Use the number of tokens the server loaded the model with.

From the command line there are a few more settings:

```sh
bobs card add http://127.0.0.1:1234/v1 gemma --model gemma-4 --context 32768 --vision
bobs card add claude opus --model opus
bobs card add codex --program ~/tools/codex
bobs card add antigravity --model gemini-4-carbon-high
bobs card off gemma    # in this folder's project, or with --project; `on` switches it on again
```

`--vision` lets a model look at images in the project. `--max-tokens` limits how long a single answer can get: see [below](#when-a-model-gets-stuck).

### Any other agent

Many agents speak the [Agent Client Protocol](https://agentclientprotocol.com), such as Goose, OpenCode or Hermes. Any of them can be a card. Set it up by itself first, then give bobs a name and the command that starts it for the protocol. The agent's own documentation has that command:

```sh
bobs card add acp goose -- goose acp
bobs card add acp helper --model my-model --mode auto --look-mode plan -- hermes -p helper acp
```

- **It works the way you set it up,** with its own tools, memory, skills and limits. That's the reason to do this instead of adding a model: a model runs in bobs' own loop and sandbox, an agent brings its own.
- **It isn't in bobs' sandbox,** and it can reach whatever you let it. If you want that kept small, set that in the agent.
- **`--model`** is one that the agent offers. `bobs model NAME` lists them, and `w` on the board. Without it, the agent uses what it's set to. A chat that's there already can keep the model it had until you clear it.
- **`--mode` and `--look-mode`** say how freely it works, by the agent's own names: one for work, one for when it may only look. If you get one wrong, the card says which there are.
- **When it may only look,** such as while another card changes the project, bobs tells it so, gives it its look mode, and refuses what it asks for. It can't do more than that. An agent that changes files anyway isn't stopped, so choose a mode that really only reads, and give it no reviewer or researcher role if there's none.
- **Nobody approves anything.** What the agent would ask you about is refused, and you get a note. Some agents go on without it, others end there. If that happens too often, choose a mode in which it asks less, or allow it in the agent's own settings.
- What you write while it works, it reads when it's finished with what it's doing.
- It starts at priority 50, because bobs doesn't know what it costs.
- An agent that keeps working in a program of its own is told to stop, but bobs can't check that it did. If bobs itself is killed, such an agent can go on for a while.

### When a model gets stuck

bobs doesn't limit how much a model of your own, or one at OpenRouter, thinks or writes. It watches the answer while it's written instead:

- **It only repeats itself:** that answer is stopped, and the model is told to try something else. After three in a row the run ends.
- **It's been on one answer for 10 minutes:** you get a note in the chat. It goes on, because it may only be hard work. Stop it if it looks wrong.
- **Its run takes two hours:** it ends, also in the middle of an answer.

This only notices the same words over and over: a passage of up to 8,000 bytes that comes back at least four times in a row, and 8,000 bytes of that in all. In what it writes to a file or gives a command, it takes 32,000. So a table with a page of equal rows is fine. If you want the same line a thousand times, ask for a command that writes it. A model that goes in circles with other words each time is for you to spot, or for the time limit.

If an answer gets longer than the model has context for, its server cuts it off. The model is told to carry on, and bobs keeps your request and the end of what it wrote.

If you'd rather have a limit, add the card with `--max-tokens 8000`, or another number up to half of its context. Then an answer is cut off there, and nobody watches for repeats. Thinking counts too, so leave enough room.

Cards from before keep the limit they had. `bobs cards` shows which ones have one. To be rid of it, remove the card and add it again, with `--vision` if it had that. Its chats stay, but its roles, priority and lead go with it, so [set those again](#roles-and-priority) in each project.

### Swapping the model

Press `w` on a card for the models it can have, and Enter to swap. The agents are asked themselves, so the list is what your account and version offer now. For a model of your own it shows what its server has, and other servers on this computer. For a card at OpenRouter it shows [those that can get the work](#who-gets-your-work), with what they cost. The last row is for a model that isn't listed, or a server on another computer.

- A swap counts **in all projects**. To have two models side by side, add a second card.
- Chats, roles and priority stay. A card that's working finishes its turn with the old model and reads your next message with the new one.
- **Default** is what the agent itself is set to.
- A limit set with `--max-tokens` stays, but becomes at most half of the new model's context.
- A new model of your own starts without `--vision`, because not every model can look at images.
- At OpenRouter, a new model's context and vision are looked up again. `--effort`, `--providers` and what they [may do with your work](#who-gets-your-work) stay.

From the command line, `bobs model claude` lists them and `bobs model claude haiku` swaps.

### OpenRouter

A card can run on a model at [OpenRouter](https://openrouter.ai). It works like a model of your own, in the same sandbox, but costs credits. So it starts at priority 50, after what's free.

```sh
bobs key openrouter    # paste your key; it isn't shown
bobs card add openrouter --model deepseek/deepseek-v4.1-flash-1214
bobs card add openrouter careful --model deepseek/deepseek-v4.1-flash-1214 --effort high --providers fireworks/us,together/us
```

On the board: press `a`, go to the last row, and type `openrouter deepseek/deepseek-v4.1-flash-1214`. Models come and go, so look at [OpenRouter's list](https://openrouter.ai/models) for one that you like.

- **The key** is used for all your OpenRouter cards. It's in a file of its own that only you can read, and never in a chat, a card or a project. Models in bobs' sandbox can't see it, and Antigravity isn't allowed to read it. Claude Code, Codex and agents that you added yourself can read what you can, so bobs can't keep it from them.
- **What a model can take,** its context and whether it sees images, comes from OpenRouter. If its providers differ, the smallest context counts. `--context` sets something else.
- **Long answers** aren't limited. bobs [watches them](#when-a-model-gets-stuck), as for your own models. `--max-tokens` sets a limit instead.
- **Costs.** bobs doesn't limit what you spend. Set a limit for the key at OpenRouter. At every step, a model gets the whole chat again, and some have room for a million tokens. With `--context 128000`, bobs shortens long chats earlier. If the line breaks in the middle of an answer, it's asked again, twice at most. `bobs doctor` checks the key and says how much of its limit is left.
- **Going back to an older bobs:** remove these cards first. One that doesn't know them can't read your cards, and doesn't start.

#### Who gets your work

That's everything the model gets to see: your messages, the files it opens, the project's memory and what you said [about yourself](#about-you).

| | Providers may keep it | and train on it |
|---|---|---|
| without an option, or `--keep-nothing` | no, with [one exception](#not-quite-nothing) | no |
| `--may-keep` | yes | no |
| `--may-train` | yes | yes |

Some models only run at providers that keep what they're sent. If you pick one, bobs says so, and it's your choice:

```sh
bobs card add openrouter opus --model anthropic/claude-opus-5.6 --may-keep
bobs model opus deepseek/deepseek-v4.1-flash-1214 --keep-nothing    # take it back, with a model that works without it
```

On the board, type the option after the model.

- It counts for this card only, and shows wherever the card does. It stays when you swap the model. A card that's working finishes its turn as it began.
- bobs passes your choice on, and goes by what OpenRouter says about its providers. If your privacy settings there are stricter, those count: no option here gets around them.
- With one of these options, the list for swapping shows every model that can call tools. OpenRouter doesn't say beforehand which of them your choice, or your `--providers`, leaves out.
- **`--providers`** narrows it down further, to the ones you name, as OpenRouter writes them. A name such as `fireworks` includes all of its variants. If no provider is left, bobs says so instead of using another.

##### Not quite nothing

Some providers that count as keeping nothing may still keep your work for a while, any of it, to look for abuse. OpenRouter calls that Safety Retention. Most accounts allow it, unless you choose "ZDR only" in your [privacy settings](https://openrouter.ai/settings/privacy) there. bobs can't do that for you. After that, some models no longer work, such as most of Google's. bobs can't see that setting, so it only shows at the first message. In the list for swapping, models that this can happen to say "may be kept to look for abuse".

## Roles and priority

Press `e` on a card. Space ticks a role, Left/Right or digits set the priority, Enter saves. Roles belong to the project, so a card can lead in one and review in another.

| Role | What it does | Handed-out work can change files |
|---|---|---|
| lead | does what you ask in Everyone, or hands it out. Only one card can have it | |
| worker | does clear pieces of work | yes, one worker at a time |
| researcher | finds things out | no |
| reviewer | checks work | no |

Priority is 1 to 99, and **the lowest number goes first**. Your own models start at 10, all others at 50.

If you take the lead role off a card without giving it to another, nobody does the work you ask for in Everyone until you choose a new lead (`l`).

### How the lead hands out work

1. The lead ends an answer with lines such as `HAND worker: ...`. You can see them in the chat.
2. The free card with that role and the lowest priority number gets the work. If all are busy, it waits. If the card fails, the next one gets it.
3. Researchers and reviewers work at the same time; workers go one after another.
4. The reports go back to the lead, and show in the chat. It goes on from there, up to 10 times in one request.

A reviewer is never the one who did the work, if there's another. The lead can also name a card instead of a role.

The lead decides when to do this. To be sure, ask for it: "have a worker do this and a reviewer check it". It only works when the lead has other cards in the project.

Helpers do the work in their own chats, so they remember what you discussed there. If you write to the lead meanwhile, it reads your message once they're done. Stopping the lead stops its helpers.

## Chats

- **A card's own chat:** it does what you ask, whatever its role.
- **Everyone:** all cards answer at once. Those that aren't the lead can only look, and stay quiet if they have nothing to add. Cards also get what was said there as background the next time you write to them.
- **While a card works,** you can write to it. Your own models and those at OpenRouter read it at their next step, all others when they finish what they're doing.
- **If another agent is working in the project,** the card can only look, and the chat says so.
- **[NEEDS YOU]** means a card can't go on without an answer. Write it in that chat.

## Jobs

A chat is best for a question or one change. For work with several parts, start a job: press `j`, then `n`, and say what you want.

1. **Plan.** The lead looks at the project and splits the work into steps, each for a worker or a researcher.
2. **Work.** Each step goes to the free card with that role and the lowest priority number. Workers go one after another; researchers can work at the same time.
3. **Review.** If a worker did anything, a card that didn't work on it checks the result. It can send the work back twice. If there's no other card, the job goes on and the report says that nobody else checked it.
4. **Report.** The lead tells you what was done and what's still open, and notes what's worth remembering.

Enter on a job shows its steps. Up/Down selects one, and below it you see what its agent does. By default the screen follows whoever is working; End goes back to that.

| If | Then |
|---|---|
| it has a question | it's under NEEDS YOU. Press `j`, open the job, press Enter and answer |
| a card fails | the next card takes over, and is told to look at what's there first |
| all cards fail | it waits for you. `r` tries them all again |
| you press `x` | it stops. The changes so far stay. `r` goes on with it |
| bobs crashes or the computer restarts | it goes on the next time bobs starts, which can be [by itself](#starting-by-itself). The step that was cut off starts again; steps that were done don't. After three times in the same step it waits for you |
| you use `bobs shutdown` | it stops, and `r` goes on with it |

Jobs don't use the chats: agents don't see your chats in a job, nor the job in a chat. Put what they need in the job itself. You can go on chatting while a job runs, but only one agent changes the project at a time. Jobs don't commit anything to git unless you ask for that.

## Memory

What the agents of a project know together: facts, decisions, conventions and lessons. Each note is a small file in `.bobs/memory/` in the project.

- **Who writes them.** Agents do, when you tell them to remember something or correct them, when they find out something that isn't obvious, and at the end of a job. The chat shows each note that was added. You can write notes too, with `n`.
- **Who reads them.** Every agent in the project. It gets the pinned notes and those that share the most words with the work, about 4,000 characters in all. It can search the rest by itself.
- **Tidying.** At the end of a job, the lead retires notes that turned out wrong or say the same as another. In a chat, tell an agent to forget something. Pinned notes stay until you unpin them.

| Key | What it does |
|---|---|
| Up/Down | select |
| Enter | change the text |
| n | write a new one |
| p | pin it: agents always get it, and can't retire it |
| r | retire it, or bring it back |
| u | show the retired ones too. They're kept in `.bobs/memory/retired/` |

You can also edit the files yourself, or write one: any `.md` file with a name in small letters, digits and dashes works.

**In git or not?** That's up to you. Commit `.bobs/memory` to share it with others who work on the project, or put `.bobs/` in `.gitignore` to keep it to yourself. Notes with something that looks like a key are refused, but bobs can't recognise every secret, so read them before you publish them.

## Skills

A skill is a folder with a `SKILL.md`: instructions for one kind of work, and scripts if it needs them. It's the format that Claude Code and Codex use too. Five come with bobs: `coding`, `code-review`, `research`, `book` and `general`.

**Using them.** Every agent gets the names and short descriptions of those that are on in its project, and opens the ones that fit. To have one used, name it in your message: `Use /research to compare these two`.

**Per project.** No skill is on until you choose it. When you start a project, you do that right after choosing its agents. Later, press `s` in the project. Space switches one on or off, `a` all of them. Agents aren't told about one that's off, but you can still name it. Projects from before this was so keep the skills they had.

**New ones from agents.** Say "make a skill out of this". Agents may also make one by themselves if they worked out something that will help again. It works at once in the project where it was made. Under NEEDS YOU you see that it waits: press `s`, Enter to read all of it, then `y` to share it or `n` to throw it away. Once it's shared, you can switch it on in your other projects. If it changes a skill you have, you see what's different.

**Adding them yourself.** At the end of the list: from what's installed for Claude Code or Codex, or from a folder or a git address, such as `https://github.com/WHO/REPO/tree/main/skills/NAME`. The originals stay as they are, and you read each one before it's shared. Some have a licence that doesn't let you pass on copies; bobs says so if it can tell. No licence at all doesn't mean you may.

**What bobs checks.** Skills with something that looks like a key are refused. You get a warning for scripts, email and IP addresses, paths in your home folder, and invisible characters. It can't find everything, so do read them.

**Where they are.** In `skills/` at the top of this repo, as plain files. Commit them like anything else, and remember that pushing publishes them. `bobs skill folder ~/my-skills` moves to another folder, such as a repo of its own, and copies them there.

Agents don't work from that folder but from approved copies. So a change there, from your editor or a `git pull`, also waits for you. Removed and replaced versions are kept in `~/.local/share/bobs/skills/old`. Claude Code runs with your permissions, so it could get around all this if it tried; bobs puts back approved copies that were changed.

```sh
bobs skills                                # all of them
bobs skill show research
bobs skill add installed                   # list what could be added
bobs skill add ~/some/folder NAME
bobs skill approve NAME                    # shows it, then asks
bobs skill off book --project shop
bobs project add ~/code/shop --skills coding,code-review
```

## About you

`bobs about "I'm Sam. Keep answers short."` tells all your agents something about you, in every project. `bobs about` shows it and `bobs about --clear` removes it. Claude Code, Codex, Antigravity and models at OpenRouter get it too, so it also goes to Anthropic, OpenAI, Google, or OpenRouter and its providers.

## Starting by itself

`bobs service on` has your system start bobs when you log in, and again if it crashes. Jobs that were cut off then go on without you. `bobs service off` stops that, and `bobs service` says which it is. It needs systemd, which most Linux systems have.

- After `bobs shutdown`, it stays off until you use bobs or log in again.
- It uses the `PATH` you had when you turned it on. If you install a program somewhere new and the agents can't find it, run `bobs service on` again.
- To have it start with the computer, before you log in: `loginctl enable-linger`.

## Coming from the Python version

In a project's folder, run `bobs import` with the folder of your Python copy, such as `bobs import ~/code/Counsel-of-Bobs`. While its `agents` command is still installed, `bobs import` alone finds it. It only reads there, and asks before it takes anything:

| | |
|---|---|
| Projects | those that aren't in your list yet |
| Cards | those you don't have yet. Not the ones that need a key or `https://`, or reach a model through Claude Code; it says what to do instead. A limit on answers (`max_tokens`) comes along |
| Roles and priorities | for this project |
| Your name and "about you" | for [all agents](#about-you) |
| Lessons | you choose which become part of this project's [memory](#memory) |
| Chats and jobs | copied to `~/.local/share/bobs/from-python/`, for you to read. Agents start afresh |

Your own job packs and `my-rules.md` don't come over. Ask an agent to make a skill out of them.

You can run it again, for example to give another project other lessons. If both versions are installed, don't let them work in the same folder at once.

## Commands

`bobs help` lists them. Without `--project`, they use the project whose folder you're in.

```sh
bobs send qwen "Fix the failing test"         # watch it work; Ctrl-C only stops watching
bobs send everyone --detach "Review the API"  # don't watch
bobs send claude --fresh "New subject"        # forget the chat first
bobs watch --all                              # everything in the project, from the start
bobs roles                                    # who does what here
bobs role qwen worker,reviewer --priority 5
bobs job new "Add discounts, with tests"      # watch it until it's done or has a question
bobs job answer 3 "Round half up"
bobs jobs
bobs memory
bobs memory add --kind decision "We support Python 3.12 and newer"
bobs status
bobs stop qwen
bobs doctor
bobs shutdown
```

## Limits

A run of one agent ends after 2 hours. For your own models, one command can take up to 10 minutes, a run up to 250 steps, and one answer can be up to 16 MB.

A job's plan has at most 12 steps. A memory note, and what you say about yourself, can be up to 1,000 characters.

## Where things are

| | |
|---|---|
| `~/.config/bobs/` | cards, projects and what you said about yourself |
| `~/.config/bobs/openrouter-key` | your OpenRouter key |
| `~/.local/share/bobs/projects/NAME/events.jsonl` | everything that happened in a project |
| `~/.local/share/bobs/projects/NAME/jobs/` | its jobs |
| `.bobs/memory/` in a project | what its agents know |
| `skills/` in this repo | the shared skills, unless you moved them |
| `~/.local/share/bobs/skills/` | approved copies, what waits for you, and old versions |
| `~/.local/share/bobs/daemon.log` | what the background program had to say |

In your projects, only the memory is stored, and in this repo only the shared skills. `BOBS_HOME=/some/folder` puts settings and data in one folder, for trying things out apart from your real setup.

## If something's wrong

| | |
|---|---|
| `bobs: command not found` | use `./target/release/bobs` in the `rust` folder, or run `./install.sh` there: see the [install steps](../README.md#install) |
| A model server isn't found | is it running, on one of the ports above, over `http://` and without a key? Otherwise type its address |
| "claude isn't installed", but it is | add it with `--program` and the full path |
| Claude Code, Codex or Antigravity fails | run `claude`, `codex` or `agy` by itself once and sign in |
| A model at OpenRouter fails | `bobs doctor` says whether the key works. "Out of usage" means that your credits or a limit that you set there are gone |
| Another agent fails | start it by itself once with the same settings. "It has no mode called" means that its own name for it is another one; the message lists them |
| Antigravity "wasn't allowed to do something" | it wanted to go outside its sandbox or the project. It goes on without that, and says in its answer what it couldn't do |
| "`.agents` is a link" (or `.bobs`, `.agent`, `_agents`, `_agent`) | an agent could swap a link for a folder with its own hooks or notes. Put a real folder there, or let it only look |
| "`.agents` is locked by another program" | something in the project has locked that folder. `lsof .agents` shows what |
| "Can't be protected, because the project's folder is read-only" | an agent could make it writable, and then `.agents` too. Make it writable yourself, or let it only look |
| "There are too many git repos in this project" | Antigravity gets a rule for each, and there's no room for more than about a thousand. Add a smaller folder as the project |
| "The sandbox can't start" | `bobs doctor` says why. On Ubuntu, see the [install steps](../README.md#install) |
| Agents fail in a project that's been moved or deleted | `bobs doctor` finds it. Take it off the list with `r`, and add it again from its new place |
| An older version is still working | wait until it's done, or `bobs shutdown` |
