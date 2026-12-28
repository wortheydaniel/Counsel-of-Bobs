<!-- Replaced when bobs updates. Put your own notes in private/<agent>.md and standing rules in rules/. -->
# The agent team

How to give agents work. This is for you, and for the lead that hands out the jobs. Who's in the team and what each one is for comes from `settings.json`; every agent gets that list by itself.

Paths here start in bobs' folder (`~/bobs`, or `$BOBS_HOME` if set).

## Who does what

1. **Exact steps, clear finish** → a free local agent if you have one, otherwise another helper. If a local model server is off, someone else takes it.
2. **Research and anything open-ended** → a helper suited to it.
3. **Someone is out of usage** → the job pauses and says so. Give it to another agent: "Handing a job over" below. Don't switch agents in the middle of a job that's going fine.
4. **Review** → the reviewer first, then the lead. If the reviewer did the main work, the lead reviews it alone.
5. **The lead out of usage** → its jobs wait. The others still answer on the board.

## Rules for every job

- Whole jobs in one go: every step, the input files, the output names, and a checklist at the end. Never "figure out how to...".
- Never invent facts. Unknowns are `[PLACEHOLDER]`, plus a list of questions.
- The standing rules and the team lessons go to the agent by themselves. Don't repeat them in the task; only write down what's different for this job. The rules win over skills, templates and examples.
- Nobody sends anything to other people or spends money without the owner's OK. Using a paid agent for reviews, or for a job whose agent is out of usage, is the exception.
- Don't start a job for an agent whose card says RUNNING: something else may be driving it.
- Put the job's files in its folder. An agent starts in the job's `work/`, so a file next to it is `../<file>`. Use full paths for anything else.
- Most harnesses run directly on the computer without a sandbox, so name in the task which files outside of `work/` may change. Antigravity's sandbox only reaches the job's folder and `work_folder` (if set).

## A job

The same for every agent:

1. Make the folder `<agent>/jobs/<job>` and write `task.txt` in it. `templates/job.txt` is a good start.
2. `bobs <agent> <job>` starts it. (`bobs <agent> <job> <file>` starts it with another file.)
3. `bobs <agent> <job> -` goes on with it, if it paused.

In the job's folder are then: `<agent>_report.md`, `<agent>_log.md` with every step, and `<agent>_context.txt` with how much of what the model can hold is used.

| Exit code | Meaning | What to do |
|---|---|---|
| 0 | Done | Read the report |
| 2 | Paused: you stopped it, or its harness failed | It says why. Go on with `-` |
| 3 | Blocked: it needs something | The report says what. Write the answer to a file in the job's folder and run `bobs <agent> <job> <that file>` |
| 1 | It couldn't run | It prints why |

One run goes on until the job is done, so start it in the background. The conversation stays in the harness: the agent gets the rules once, at the start. After changing the rules, start the job again under a new name.

**A job that's going gets your messages.** What you write in the agent's chat reaches it in the middle of the job.

### Handing a job over

1. Make `<other>/jobs/<job>/` and copy the other job's `task.txt`, its input files and what's finished into it.
2. Change paths in `task.txt` from the one folder to the other.
3. `bobs <other> <job>`.
4. If the reviewer did the work, the lead reviews it.

If the first agent's usage comes back meanwhile, the second one still finishes the job.

## Reviews

1. `bobs review <finished job> --focus "what to look at hardest"`. It takes a job's name or its folder. If two agents have a job with that name, say which, for example `<agent>/jobs/<job>`.
2. It makes the job `review_<finished job>` and prints the command that runs it.

It lists every non-hidden file in the finished job's `work/` folder (skipping `target`, `node_modules`, `__pycache__`, `vendor`, and `progress.md`). Name files that are somewhere else with `--focus`. The review is `work/review.md` in the review job's folder: `VERDICT: PASS` or `FIX`, then numbered findings with where, what's wrong, the fix and how serious it is.

The lead reads it, checks the must-fix items and whatever the reviewer couldn't check, and does the final check on what matters most. Fix small things directly, or send one clear fix list to the agent that did the work.

The checklist is `templates/review_job.txt`. For one of your own, copy it to `private/review_job.txt` and change it there; that one is then used instead.

## Any agent's card, and other programs

- `bobs stat <agent> RUNNING --job <job> --note "what I'm doing" [--model "<text>"]`, and `bobs stat <agent> IDLE --note "finished"`. `--model` sets the card's `MODEL` line for programs bobs can't see.
- `--of <total chunks>` or `--eta <minutes>` gives the header a time left.
- `bobs take <agent>` prints new messages and marks them as read.
- Any other program or script gets its own card the first time it reports: `bobs stat <name> RUNNING --job <job> --log <its log>` (a full path, or one in this folder).

## Watchers, not limits

No agent has a limit on how much it thinks, reads or writes, or how long it takes. A limit also cuts off good work. They're watched instead:

- **Repeating:** when what an agent writes is one piece over and over, it's stopped and told.
- **The same step again:** the same after 12 times the same step with the same result.
- **No sign of life** for 60 minutes from its harness: the same.
- Three of these in one job, and it stops as BLOCKED.
- **Taking long:** the card says every minute how long it's been, so you can see it's alive. Nothing is stopped for being slow.
- A watcher only sees the same words again. An agent that goes in circles with new words each time is for a person to notice, on the card or in the job's log.

**You're the brake:** send `/stop` to an agent and it stops within seconds, in the middle of an answer or a command. Send it to the group and everyone who's working stops. A stopped job goes on with `-`.

What's left isn't bobs':

- **The harness's own limits.** Hermes, for example, ends a command after `terminal.timeout`, and a prompt after `max_turns` steps; bobs then tells the agent to go on. Both are in the profile's `config.yaml`. Claude Code's limits are raised (`src/harness/claude.rs`).
- **What a model can hold,** and what happens when that's full. That's the harness's job too.
- **Money:** whatever is on your account, and any limit you set there.

## Team lessons

One short shared list in `notes/`, so what one agent learns the others don't repeat.

- **Collecting:** agents end a report with `LESSON:` lines when they hit something worth remembering (`LESSON(name):` is for another agent, for example from a review). They land in `notes/inbox.md` when the job is done. By hand: `bobs notes add <agent> "lesson"`.
- **Tidying:** the watcher has the reviewer merge the inbox into `notes/LESSONS.md` when 3 notes are waiting or one has waited 15 minutes. Repeats raise a counter instead of adding a line, and job-specific facts are dropped. Without a reviewer, the notes go in as they're written. The list stays at 25 or fewer. By hand: `bobs notes tidy`.
- **Using:** each agent gets only the lessons tagged for it, or for everyone, when a job starts. The lead reads `notes/LESSONS.md` before handing out work.
- **Retiring:** `bobs notes fix L4 "how"` when it's fixed, `bobs notes promote L4 "where"` when it's written into a rule or a README for good. Lessons not seen for 45 days are archived. Retired ones go to `notes/archive.md` with the reason; every raw note stays in `notes/history.md`.
