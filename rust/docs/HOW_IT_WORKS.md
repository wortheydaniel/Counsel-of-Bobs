# How `bobs` works

`bobs` is a single Rust binary that plays three roles: the terminal board (`bobs`), the background watcher (`bobs watch`), and the job runner (`bobs <agent> <job>`). There is no daemon or database; they coordinate through plain files and flock locks inside `~/bobs` (or `$BOBS_HOME`).

## Built-in files and updates

At startup (`paths::init_home()`), `bobs` ensures its folder exists with mode `0700` (refusing `$HOME`, parents of `$HOME`, and non-empty directories that don't belong to `bobs`). It embeds and refreshes:

- `watcher_prompt.md`
- `TEAM.md`
- `templates/job.txt`
- `templates/review_job.txt`
- `rules/README.md`

If a file is missing or differs from the embedded version, it is replaced atomically. Your own files (`settings.json`, `private/`, other `rules/*.md`, `notes/`, chats, and jobs) are never overwritten.

## Messages and the watcher

- Writing on the board (or `bobs send`) appends a line to `dashboard/inbox/<name>.txt` and adds the message to `dashboard/chat/<name>.md`.
- `bobs watch` runs one thread per conversation lane. Before marking messages read, it saves them to `dashboard/chat/.pending.json` so a restart recovers interrupted answers (up to 2 tries).
- For the `group` chat, helpers reply in parallel (a bare `PASS` stays silent), then the lead answers after reading their replies.
- Sending `/stop` cancels an active turn (`session/cancel` or signal to the process group). Sending `/new` clears the saved harness session ID.
- If `bobs watch` runs with no agents configured, it simply waits until you add one and `settings.json` changes.

## Jobs and recovery

- A job lives in `<agent>/jobs/<job>/` with `task.txt`, `work/`, `<agent>_session.txt`, `<agent>_log.md`, `<agent>_status.txt`, `<agent>_context.txt`, `<agent>_chunks.txt`, and `<agent>_report.md`.
- File locks in `.locks/` guarantee one watcher and at most one active job per agent.
- Writes use atomic rename (`replace()`) or `O_NOFOLLOW` (`append()`/`overwrite()`) to avoid following symlinks placed in agent-writable folders.
- Finished jobs exit `0` when the report ends with `DONE`, `2` when paused, and `3` when `BLOCKED`.
- On crash or restart, resuming with `-` uses the harness's session resume or replays `tasks.md` pointing at `<agent>_log.md` if the session is gone. Hermes `/discard <n>` errors are handled automatically.

## Harnesses

- `src/harness/claude.rs` drives `claude -p --output-format stream-json --verbose --permission-prompts none`.
- `src/harness/acp.rs` speaks ACP JSON-RPC over stdin/stdout to `hermes`, `agy`, `codex-acp`, `opencode`, or any custom command.
- Every spawned harness runs in its own session (`setsid`) and receives `BOBS_ROOT` and `BOBS_AGENT` environment variables so the board's per-card CPU/RAM meter counts only processes started by this `bobs` instance (and their descendants).

## Stuck-loop watchers

- `Watch` stops exact repeated output text (8 KB).
- `Same` stops 12 identical tool-call + output pairs.
- `is_dead` stops a harness silent for 60 minutes (accounting for the lead waiting on helpers).
- After three stops in one job, the job ends as `BLOCKED`.

## GPU and online checks

- `src/system.rs` reads NVIDIA GPUs via `nvidia-smi`, AMD GPUs via `/sys/class/drm` (`0x1002`), and Intel GPUs via `xe`/`i915` idle residency counters (`0x8086`), hiding small integrated GPUs when discrete cards are present.
- Online checks only run when configured or applicable: weather (`weather`), model server (`model_server`), OpenRouter credit (when a key is found), and Antigravity quota (when an agent uses `agy` and `agy` is installed).
