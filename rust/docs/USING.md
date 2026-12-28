# Using `bobs`

Reference for every key, command, and setting in `bobs` `0.2.0-preview`.

## Keys on the board

| Key | Action |
|---|---|
| `↑` / `↓` (or `j` / `k`) | Select a card |
| `1`–`9` | Jump directly to a card |
| `Enter` | Write a message to the selected card (type `/stop` to cancel, `/new` to reset chat) |
| `PgUp` / `PgDn`, `Home` / `End`, mouse wheel | Scroll the chat pane |
| `c` | Archive and clear the selected chat (asks `y` first) |
| `t` | Toggle the live thinking pane (shown at 180+ columns) |
| `a` | Add a card (discovers installed harnesses, or accepts a custom ACP command) |
| `r` | Remove the selected card, after `y` (not the group, the reviewer or a busy one, and not the lead while others are left) |
| `v` | In a window under 120 columns: show the chat full screen; `q` or `Esc` goes back |
| `s` | Open the settings screen (edit `model`, `effort`, `lead`, and `reviewer`) |
| `q` | Quit the board (the watcher and running jobs keep going) |

## Commands

```sh
bobs                                        # open the board
bobs --once                                 # print a plain-text snapshot

bobs send <agent|group> "text"              # send a message (same as typing on the board)
bobs take <agent>                           # print new messages and mark them read
bobs clear <agent|group>                    # archive a chat and start fresh

bobs <agent> <job>                          # start or resume <agent>/jobs/<job>
bobs <agent> <job> <file>                   # start with <file>, or answer a blocked job
bobs <agent> <job> -                        # resume a paused job
bobs review <finished job> [--focus "..."] [--name NAME]

bobs stat <agent> <STATE> [--job NAME] [--chunk N] [--of TOTAL] [--eta MINUTES] [--note TEXT] [--log FILE] [--model TEXT]
bobs notes add <agent> "lesson" [--job NAME]
bobs notes for <agent> | fix <ID> "how" | promote <ID> "where" | tidy | status

bobs watch [--once]                         # run the watcher (service bobs-watch runs this)
bobs service [on|off]                       # manage systemd user service bobs-watch.service
bobs doctor                                 # check folder, settings, agents, and optional tools
bobs where <folder | work>                  # print bobs' folder or configured work_folder
```

Job exit codes: `0` done, `2` paused (resume with `-`), `3` blocked (needs input), `1` couldn't start.

## Folder layout

`bobs` stores everything in `~/bobs` (or `$BOBS_HOME`), created with mode `0700` on first start:

| Path | Owned by | Purpose |
|---|---|---|
| `watcher_prompt.md`, `TEAM.md`, `templates/`, `rules/README.md` | bobs | Built-in files, replaced on update |
| `settings.json` (`0600`), `settings.json.bak` (`0600`) | you | Team, settings, and byte-preserving backup |
| `private/` (`0700`) | you | `<agent>.md` private instructions, custom `job.txt` / `review_job.txt` |
| `rules/*.md` | you | Standing rules included in every job prompt |
| `dashboard/` | bobs | Status cards, inboxes, chats, archives, live thinking streams |
| `notes/` | bobs | `LESSONS.md`, `inbox.md`, `archive.md`, `history.md` |
| `<agent>/jobs/<job>/` | bobs | `task.txt`, `work/`, logs, context, session ID, report |
| `.locks/` | bobs | File locks for watcher and running agent jobs |

## `settings.json`

Every key is optional. With no `settings.json`, `bobs` starts empty and opens the add-card screen.

```json
{
  "owner": "Alex",
  "about_owner": "Alex maintains a small web app.",
  "work": "code and documentation",
  "computer": "desktop",
  "weather": "",
  "model_server": "http://localhost:1234",
  "work_folder": "~/projects/my-app",
  "rules": ["rules"],
  "lead": "claude",
  "reviewer": "checker",
  "agents": [
    { "name": "claude", "harness": "claude" },
    { "name": "qwen", "harness": "hermes", "profile": "qwen", "local": true, "role": "exact steps" },
    { "name": "antigravity", "harness": "agy", "effort": "high", "role": "research" },
    { "name": "checker", "harness": "hermes", "profile": "checker", "role": "review" }
  ]
}
```

### Top-level keys

- `owner`: Your name (default: capitalized `$USER`).
- `about_owner`: One short sentence included in prompts.
- `work`: Short description of what the team works on.
- `computer`: Name shown in the board header (default: hostname).
- `weather`: City or postal code. **Empty disables weather** (no internet request). When set, uses Celsius, or Fahrenheit for US locales (`*_US`).
- `model_server`: Base URL of a local OpenAI-compatible server (trailing `/v1` is stripped). The board labels it `LM Studio` only if `/api/v0/models` responds with a `data` array; otherwise `model server`.
- `work_folder`: Optional project folder the team works on. Can be anywhere except `$HOME`, a parent of `$HOME`, or a folder containing `bobs`' own folder. Passed to agents and to `agy` as an additional directory.
- `rules`: Files or folders of standing rules (default: `["rules"]`).
- `lead`: Optional. Defaults to the first entry in `agents`.
- `reviewer`: Optional. Receives `bobs review` jobs and tidies `notes/LESSONS.md`.
- `agents`: List of agent entries, in card order.

### Agent keys

- `name` (required): Lowercase identifier (also its folder name). Reserved words: `group`, `you`, `all`, `send`, `take`, `clear`, `stat`, `review`, `notes`, `watch`, `doctor`, `service`, `where`, `help`, `watcher`, `bobs`, `none`.
- `harness` (required): `claude`, `hermes`, `agy`, or `acp`.
- `profile`: Hermes profile name (for `harness: "hermes"`).
- `command`: Array of strings (required for `harness: "acp"`, optional override for others).
- `model`, `effort`, `mode`: Passed to the harness when non-empty.
- `approve`: For ACP harnesses: `ask` (default), `yes`, or `no`.
- `tools`: Allowed tools string for `harness: "claude"`.
- `about`, `role`, `notes`: Text/paths included in the agent's instructions.
- `local`: `true` if the agent uses `model_server` (enables readiness line and faster polling while busy).

## OpenRouter balance

`bobs` never sends prompts to OpenRouter itself; harnesses do. If an OpenRouter key exists, the board displays your balance/budget. `bobs` checks:

1. `OPENROUTER_API_KEY` environment variable
2. `~/.config/bobs/openrouter-key` (`header = "Authorization: Bearer ..."` format)
3. `~/.config/bobs/openrouter.env` (`OPENROUTER_API_KEY=...`)
4. `~/.hermes/.env` and `~/.hermes/profiles/*/.env` (only if at least one agent uses the `hermes` harness)

## Skills

`skills/` in the repository is kept from `0.1.0` and is **not loaded** by `0.2.0-preview`. Install or configure skills directly in each agent's harness.
