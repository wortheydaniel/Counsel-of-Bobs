# Next steps: two ways to go

Notes for deciding what to do with this branch. **Nothing here is decided or built yet.** The sizes are estimates, with tests: code that already exists in one version was counted, plus what it takes to connect it to the other.

This branch has no projects, shared skills or project memory. Bobs on `main` has them, but not what this branch adds. Either one could get what it's missing.

| | A: build on this branch | B: build on bobs as it is on `main` |
|---|---|---|
| **To build** | about 5,200 lines | about 2,200 lines, on top of [#22](https://github.com/wortheydaniel/Counsel-of-Bobs/pull/22) |
| **You'd lose** | the sandbox, models without an agent program around them, the guide, jobs planned in steps | nothing that bobs has now |
| **You'd get** | a simpler program: no background server, plain files in `~/bobs`, about a quarter less code than B | today's screens and background server, with the best parts of this branch |

## A: projects, skills and memory into this branch

1. **Projects** (about 2,400 lines). Each one has its own folder, chats, jobs, lead, and agents that are switched on. An agent can work in two projects at once, unless it runs on your own model server. After this step it's good enough for every day.
2. **Skills** (about 2,200 lines). A shared folder, safety checks, your OK before a skill is shared, and on or off for each project. Agents are told which skills are on and where to read them.
3. **Project memory and pasting from the desktop** (about 700 lines). After this step it could replace today's bobs for people who only use agent programs.

Jobs planned in steps could follow, for about 1,000 lines more.

One thing to settle on the way: today's bobs lets only one agent at a time change a project. This branch has no such rule yet.

## B: the best parts of this branch into today's bobs

It starts from [#22](https://github.com/wortheydaniel/Counsel-of-Bobs/pull/22), which lets any agent that speaks the Agent Client Protocol be a card. Then:

- an agent can ask you for permission ([#23](https://github.com/wortheydaniel/Counsel-of-Bobs/issues/23))
- your messages reach Claude Code and other agent programs while they work, not only when they're done
- more on each card: work done today, recent jobs, time left
- what's left of your quota or credit
- no hard time limits; agents that go in circles or go silent are noticed instead

## Suggestion

**B.** It's less than half the work, and nobody loses anything they use now. A is the better choice only if the simpler design, without a background server, is worth more than that.

## To decide

1. A or B? This comes first, before anyone builds.
2. Only for A: does everything stay in one `~/bobs` folder, with each project's chats and jobs in `~/bobs/projects/<name>/`? Suggestion: yes. Your own project folders stay clean that way.
3. Only for A: are the sandbox and the guide fine to leave out?
