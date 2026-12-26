use super::*;
use crate::app::{Do, Msg, Purpose, Typing};
use crate::keys::Key;
use crate::model::tests::{asked, ended, event, text, tool};
use crate::system::Gpu;
use bobs_proto::{
    Card, CardState, Data, EndState, Event, Job, JobState, MemoryChange, MemoryEntry, MemoryKind, ModelOffer, ModelServer, Offered,
    OpenRouter, Overview, Project, Reply, Request, Running, Seat, SkillFile, SkillInfo, SkillOffer, Step, StepKind, StepState,
    Subscription, What,
};

const NOW: u64 = 1_798_130_030_000;

fn overview() -> Overview {
    let server = ModelServer {
        url: "http://127.0.0.1:1/v1".into(),
        model: "qwen3.5-122b".into(),
        context: 9000,
        vision: false,
        max_tokens: Some(100),
    };
    let card = |name: &str, lead, kind, up| CardState { card: Card { name: name.into(), lead, kind }, up };
    let project = |name: &str, blocked: &[&str]| ProjectState {
        project: Project {
            name: name.into(),
            folder: format!("/code/{name}"),
            off: vec!["codex".into()],
            seats: Default::default(),
            skills: Vec::new(),
            skills_off: Vec::new(),
        },
        running: Vec::new(),
        blocked: blocked.iter().map(ToString::to_string).collect(),
        jobs: Vec::new(),
        last: NOW - 90_000,
    };
    Overview {
        daemon: 0,
        guide: Default::default(),
        skills: Vec::new(),
        projects: vec![project("shop", &[]), project("blog", &["claude"])],
        cards: vec![
            card("claude", true, CardKind::ClaudeCode(Subscription::default()), None),
            card("qwen", false, CardKind::ModelServer(server), Some(true)),
            card("codex", false, CardKind::Codex(Subscription::default()), None),
        ],
    }
}

fn app(width: usize, height: usize) -> App {
    let mut app = App::new(width, height, None, None);
    app.now = NOW;
    app.on(Msg::Overview(overview()));
    app
}

fn open(width: usize, height: usize, events: &[(u64, &str, bool, What)]) -> App {
    let mut app = app(width, height);
    assert_eq!(app.on(Msg::Key(Key::Enter)), [Do::Open("shop".into())]);
    for (run, agent, everyone, what) in events {
        app.on(Msg::Event(0, event(*run, agent, *everyone, what.clone())));
    }
    app
}

fn shown(app: &mut App) -> String {
    let mut s = Screen::new(app.width, app.height);
    draw(app, &mut s);
    s.text()
}

fn keys(app: &mut App, text: &str) -> Vec<Do> {
    text.chars().flat_map(|c| app.on(Msg::Key(if c == '\n' { Key::Enter } else { Key::Char(c) }))).collect()
}

#[test]
fn the_list_shows_projects_and_what_needs_you() {
    let mut app = app(120, 30);
    let text = shown(&mut app);
    for want in
        ["▶ 1 shop [IDLE]", "/code/shop", "2 blog [NEEDS YOU: claude]", "Claude in blog needs your answer", "1m 30s ago", "● daemon on"]
    {
        assert!(text.contains(want), "{want}:\n{text}");
    }
    app.on(Msg::Key(Key::Click(5, LIST_TOP + LIST_ROW)));
    assert_eq!(app.on(Msg::Key(Key::Click(5, LIST_TOP + LIST_ROW))), [Do::Open("blog".into())]);
    app.on(Msg::DaemonGone);
    assert!(shown(&mut app).contains("daemon OFF"));
}

#[test]
fn the_board_shows_cards_the_chat_and_live_activity() {
    let mut app =
        open(150, 40, &[(1, "qwen", false, asked("fix it")), (1, "qwen", false, text("On it.")), (1, "qwen", false, tool("cargo test"))]);
    app.on(Msg::Event(0, event(1, "qwen", false, What::ToolOutput { call: "1".into(), text: "running 5 tests\n".into() })));
    let running = Running { project: "shop".into(), agent: "qwen".into(), run: 1, everyone: false, job: None, changes: true };
    app.overview.projects[0].running.push(running);
    let text = shown(&mut app);
    for want in [
        "▶ 1 EVERYONE [BROADCAST]",
        "3 QWEN [● RUNNING]",
        "CODEX [OFF]",
        "CHAT // EVERYONE",
        "run_shell: cargo test",
        "ROLE  lead",
        "shop  qwen",
    ] {
        assert!(text.contains(want), "{want}:\n{text}");
    }
    assert!(!text.contains("running 5 tests"));
    keys(&mut app, "3p");
    let text = shown(&mut app);
    for want in ["You: fix it", "qwen: On it.", "● Qwen: run_shell: cargo test  8s", "ACTIVITY", "running 5 tests", "can change", "▶qwen"]
    {
        assert!(text.contains(want), "{want}:\n{text}");
    }
    keys(&mut app, "p");
    assert!(!shown(&mut app).contains("ACTIVITY"));
}

#[test]
fn a_message_goes_to_the_selected_card() {
    let mut app = open(150, 40, &[]);
    let send = |card: &str, text: &str| Request::Send {
        project: "shop".into(),
        card: card.into(),
        text: text.into(),
        fresh: false,
        follow: false,
    };
    assert_eq!(keys(&mut app, "3\nhi q\n"), [Do::Ask(send("qwen", "hi q"), Purpose::Tell(String::new()))]);
    // Letters in a paste are text, not keys, and Esc throws the message away.
    keys(&mut app, "\n");
    app.on(Msg::Key(Key::Paste("one\nq x\n".into())));
    assert!(shown(&mut app).contains("▸ qwen ❯ one⏎q x"));
    for key in [Key::Home, Key::Char('>'), Key::End, Key::Backspace, Key::Ctrl('w'), Key::Char('!')] {
        app.on(Msg::Key(key));
    }
    assert_eq!(keys(&mut app, "\n"), [Do::Ask(send("qwen", ">one\n!"), Purpose::Tell(String::new()))]);
    keys(&mut app, "\nabc");
    app.on(Msg::Key(Key::Esc));
    assert!(app.prompt.is_none() && app.project.is_some());
    // One that's switched off can't get any.
    keys(&mut app, "4\n");
    assert!(app.prompt.is_none() && shown(&mut app).contains("codex is switched off"));
}

#[test]
fn clearing_asks_first_and_stopping_does_not() {
    let mut app = open(150, 40, &[]);
    assert_eq!(keys(&mut app, "3cn"), []);
    let clear = Request::Clear { project: "shop".into(), card: "qwen".into() };
    assert!(matches!(&keys(&mut app, "cy")[..], [Do::Ask(r, _)] if *r == clear));
    let stop = Request::Stop { project: "shop".into(), card: Some("qwen".into()) };
    assert!(matches!(&keys(&mut app, "x")[..], [Do::Ask(r, _)] if *r == stop));
}

fn found(models: &[(&str, Option<u64>)]) -> Vec<Found> {
    let url = "http://127.0.0.1:8001/v1";
    let model =
        |(m, context): &(&str, Option<u64>)| Found::Model { url: url.into(), offered: Offered { model: (*m).into(), context: *context } };
    [Found::ClaudeCode, Found::Codex, Found::Antigravity].into_iter().chain(models.iter().map(model)).collect()
}

fn adds(todo: &[Do]) -> &Card {
    let [Do::Ask(Request::AddCard { card }, _)] = todo else { panic!("{todo:?}") };
    card
}

#[test]
fn a_new_project_offers_what_this_computer_has() {
    let mut app = app(120, 30);
    app.overview.cards.clear();
    let [Do::Ask(Request::AddProject { project, create: true }, show)] = &keys(&mut app, "n/tmp/My App.v2\n")[..] else { panic!() };
    assert_eq!((project.name.as_str(), project.folder.as_str()), ("my-app-v2", "/tmp/My App.v2"));
    let look = Do::Ask(Request::Discover, Purpose::Found);
    assert_eq!(app.on(Msg::Answer(show.clone(), Ok(Reply::Ok))), [Do::Open("my-app-v2".into()), look]);
    assert!(shown(&mut app).contains("Looking for agents"));
    app.on(Msg::Answer(Purpose::Found, Ok(Reply::Found { found: found(&[("qwen3.5-122b", Some(9000)), ("gemma-4", None)]) })));
    let text = shown(&mut app);
    for want in [
        "▶ [ ] Claude Code",
        "[ ] Codex",
        "[ ] Antigravity",
        "[ ] qwen3.5-122b",
        "http://127.0.0.1:8001/v1",
        "Type or paste a server's address",
    ] {
        assert!(text.contains(want), "{want}:\n{text}");
    }
    app.on(Msg::Key(Key::Down));
    assert_eq!(adds(&keys(&mut app, "\n")).name, "codex");
    assert_eq!(keys(&mut app, "\n"), [], "a second Enter must not add it twice");
    // Now it's a card, in the same place in the list.
    let card = Card { name: "codex".into(), lead: true, kind: CardKind::Codex(Subscription::default()) };
    let mut overview = overview();
    overview.projects[0].project.name = "my-app-v2".into();
    overview.projects[0].project.off.clear();
    overview.cards = vec![CardState { card, up: None }];
    app.on(Msg::Overview(overview));
    assert!(shown(&mut app).contains("▶ [✓] codex"));
    assert!(matches!(&keys(&mut app, "\n")[..], [Do::Ask(Request::SwitchCard { on: false, .. }, _)]));
    // A click picks too.
    let y = shown(&mut app).lines().position(|l| l.contains("qwen3.5")).unwrap();
    assert_eq!(adds(&app.on(Msg::Key(Key::Click(9, y)))).name, "qwen");
    // This one didn't say how much context it has, so it asks.
    app.on(Msg::Answer(Purpose::Tell(String::new()), Err("no".into())));
    assert_eq!(app.on(Msg::Key(Key::Click(9, y + 1))), []);
    assert_eq!(keys(&mut app, "lots\n"), []);
    assert!(shown(&mut app).contains("End with the context size"));
    app.on(Msg::Key(Key::Ctrl('w')));
    let asks = keys(&mut app, "32768\n");
    let [Do::Ask(Request::Models { .. }, purpose)] = &asks[..] else { panic!("{asks:?}") };
    let models = vec![Offered { model: "gemma-4".into(), context: None }];
    let todo = app.on(Msg::Answer(purpose.clone(), Ok(Reply::Models { models })));
    assert!(matches!(&adds(&todo).kind, CardKind::ModelServer(m) if m.context == 32768));
    app.on(Msg::Key(Key::Esc));
    assert!(app.picker.is_none() && app.project.is_some());
}

#[test]
fn a_server_is_added_by_pasting_its_address() {
    let url = "http://127.0.0.1:8001/v1";
    for text in [url, "127.0.0.1:8001", "http://127.0.0.1:8001/", " \"http://127.0.0.1:8001/v1/chat/completions\"\n"] {
        let mut app = open(150, 40, &[]);
        keys(&mut app, "a");
        app.on(Msg::Key(Key::End));
        keys(&mut app, "\n");
        assert_eq!(app.on(Msg::Key(Key::Ctrl('v'))), [Do::Paste { selected: false }]);
        assert_eq!(app.on(Msg::Key(Key::RightClick)), [Do::Paste { selected: false }]);
        assert_eq!(app.on(Msg::Key(Key::MiddleClick)), [Do::Paste { selected: true }]);
        app.on(Msg::Pasted(Err("There's no copied text to paste.".into())));
        assert!(shown(&mut app).contains("no copied text"));
        app.on(Msg::Pasted(Ok(text.into())));
        let asks = keys(&mut app, "\n");
        let [Do::Ask(Request::Models { url: asked }, purpose)] = &asks[..] else { panic!("{asks:?}") };
        assert_eq!(asked, url);
        // With several models, you pick instead of typing a name.
        let models =
            |names: &[&str]| Reply::Models { models: names.iter().map(|n| Offered { model: (*n).into(), context: Some(8000) }).collect() };
        assert_eq!(app.on(Msg::Answer(purpose.clone(), Ok(models(&["llama-a", "gemma-b"])))), []);
        assert!(shown(&mut app).contains("▶ [ ] llama-a"));
        assert_eq!(adds(&app.on(Msg::Answer(purpose.clone(), Ok(models(&["gemma-4"]))))).name, "gemma");
    }
    // Pasting straight into the list works as well, and typing an agent's name still does.
    let mut app = open(150, 40, &[]);
    keys(&mut app, "a");
    app.on(Msg::Key(Key::Paste(url.into())));
    assert!(shown(&mut app).contains(&format!("❯ {url}")));
    app.on(Msg::Key(Key::Ctrl('u')));
    assert_eq!(adds(&keys(&mut app, "claude opus\n")).name, "claude-2");
}

#[test]
fn a_model_at_openrouter_is_added_by_its_name() {
    let mut app = open(150, 40, &[]);
    keys(&mut app, "a");
    app.on(Msg::Key(Key::Paste("openrouter".into())));
    assert_eq!(keys(&mut app, "\n"), []);
    assert!(shown(&mut app).contains("Type the model too"));
    app.on(Msg::Key(Key::Paste("openrouter acme/llama-9b".into())));
    let todo = keys(&mut app, "\n");
    let card = adds(&todo);
    let CardKind::OpenRouter(settings) = &card.kind else { panic!("{card:?}") };
    // The daemon fills in the rest, because only it knows where the key is.
    assert_eq!((card.name.as_str(), settings.model.as_str(), settings.context), ("llama", "acme/llama-9b", 0));
    assert_eq!(settings.data, Data::KeepNothing);
    // If it's refused, what was typed is there again, so that only the missing part has to be added.
    let [Do::Ask(_, purpose)] = &todo[..] else { panic!("{todo:?}") };
    app.on(Msg::Answer(purpose.clone(), Err("If they may keep it, add --may-keep".into())));
    let text = shown(&mut app);
    assert!(text.contains("add --may-keep") && text.contains("❯ openrouter acme/llama-9b"), "{text}");
    assert_eq!(keys(&mut app, "sure\n"), []);
    app.on(Msg::Key(Key::Paste("openrouter acme/llama-9b --may-keep 32.000".into())));
    let todo = keys(&mut app, "\n");
    assert!(matches!(&adds(&todo).kind, CardKind::OpenRouter(s) if s.data == Data::MayKeep && s.context == 32_000));
}

#[test]
fn the_system_line_says_as_much_as_fits() {
    let gb = 1u64 << 30;
    let gpu = |busy, used| Gpu { busy: Some(busy), memory: Some((used * gb, 95 * gb)), ..Gpu::default() };
    let mut stats = Stats { cpu: Some(5), memory: Some((25 * gb, 123 * gb)), ours: Some(412 << 20), gpus: vec![gpu(97, 88), gpu(0, 85)] };
    let line = |stats: &Stats, room| system(stats, room).join("  ·  ");
    let ram = "CPU 5%  ·  RAM bobs 412M, all 25.0/123G  ·  ";
    assert_eq!(line(&stats, 120), format!("{ram}GPU0 97% 88.0/95G  ·  GPU1 0% 85.0/95G"));
    assert_eq!(line(&stats, 78), format!("{ram}GPUs 97% 0%  ·  VRAM 173.0/190G"));
    assert_eq!(line(&stats, 60), format!("{ram}GPUs 97% 0%"));
    stats.gpus = vec![Gpu { busy: None, ..Gpu::default() }];
    assert_eq!(line(&stats, 120), format!("{ram}GPU ?"));
    (stats.gpus, stats.ours) = (Vec::new(), Some(3 * gb));
    assert_eq!(line(&stats, 120), "CPU 5%  ·  RAM bobs 3.0G, all 25.0/123G");
}

#[test]
fn roles_are_ticked_in_a_box() {
    let mut app = open(120, 34, &[]);
    assert!(shown(&mut app).contains("ROLE  lead  ·  priority 50"));
    keys(&mut app, "e");
    assert!(app.roles.is_none(), "Everyone has no roles");
    keys(&mut app, "3e");
    let text = shown(&mut app);
    for want in ["ROLES // QWEN", "▶ [ ] lead", "takes it from claude", "[✓] worker", "[ ] reviewer", "Priority  ◂ 10 ▸"] {
        assert!(text.contains(want), "{want}:\n{text}");
    }
    app.on(Msg::Key(Key::Down));
    assert_eq!(keys(&mut app, " \n"), []);
    assert!(app.roles.is_some() && shown(&mut app).contains("Tick at least one role"));
    // A click ticks, typing sets the priority, and only Enter saves.
    let row = shown(&mut app).lines().position(|l| l.contains("] reviewer")).unwrap();
    app.on(Msg::Key(Key::Click(60, row)));
    keys(&mut app, " ");
    app.on(Msg::Key(Key::Click(60, row - 1)));
    app.on(Msg::Key(Key::Click(60, row)));
    keys(&mut app, "25");
    app.on(Msg::Key(Key::Left));
    let todo = keys(&mut app, "\n");
    let seat = Seat { roles: vec![Role::Researcher, Role::Reviewer], priority: 24 };
    assert!(
        matches!(&todo[..], [Do::Ask(Request::SetSeat { project, card, seat: s }, _)] if project == "shop" && card == "qwen" && *s == seat)
    );
    // The l key gives the lead and keeps the rest.
    let todo = keys(&mut app, "l");
    assert!(matches!(&todo[..], [Do::Ask(Request::SetSeat { seat, .. }, _)] if seat.roles == [Role::Lead, Role::Worker]));
    keys(&mut app, "e");
    app.on(Msg::Key(Key::Esc));
    assert!(app.roles.is_none() && app.project.is_some());
}

#[test]
fn a_project_can_be_a_folder_you_have() {
    let top = std::env::temp_dir().join(format!("bobs-browse-{}", std::process::id()));
    for folder in ["code/shop", "code/web/.git", "code/.hidden", "code/Zoo"] {
        std::fs::create_dir_all(top.join(folder)).unwrap();
    }
    let mut app = app(120, 30);
    app.overview.projects.iter_mut().for_each(|p| p.project.folder = top.join("code").join(&p.project.name).display().to_string());
    assert!(shown(&mut app).contains("+ Open an existing folder"));
    // The third row, after two projects.
    app.on(Msg::Key(Key::Click(5, LIST_TOP + 2 * LIST_ROW)));
    let text = shown(&mut app);
    for want in ["code", "▶ Use this folder", "../", "shop/", "web/  git", "Zoo/"] {
        assert!(text.contains(want), "{want}:\n{text}");
    }
    assert!(!text.contains("hidden"));
    keys(&mut app, "w\n");
    let folder = top.join("code/web").display().to_string();
    let todo = keys(&mut app, "\n");
    let [Do::Ask(Request::AddProject { project, create: false }, _)] = &todo[..] else { panic!("{todo:?}") };
    assert_eq!((&project.name, &project.folder), (&"web".to_string(), &folder));
    // Up again, with the folder it came from highlighted. One that's a project already just opens.
    app.on(Msg::Key(Key::Left));
    assert!(shown(&mut app).contains("▶ web/"));
    assert_eq!(keys(&mut app, "s\n\n"), [Do::Open("shop".into())]);
    assert!(app.browser.is_none());
    // Typing or pasting a path works too, and a name that's taken gets a number.
    app.on(Msg::Key(Key::Esc));
    keys(&mut app, "a");
    app.on(Msg::Key(Key::Paste("/elsewhere/blog\n".into())));
    let todo = keys(&mut app, "\n");
    assert!(matches!(&todo[..], [Do::Ask(Request::AddProject { project, .. }, _)] if project.name == "blog-2"));
    std::fs::remove_dir_all(&top).unwrap();
}

#[test]
fn work_that_is_handed_out_shows_in_both_chats() {
    let by = |who: &str, t: &str| What::Asked { text: t.into(), repeat: false, by: Some(who.into()) };
    let mut app = open(150, 40, &[(1, "claude", true, asked("fix it")), (1, "claude", true, text("HAND worker: do it"))]);
    app.on(Msg::Event(0, event(2, "qwen", false, by("claude", "do it"))));
    let shown_now = shown(&mut app);
    assert!(shown_now.contains("Claude: waiting for qwen"), "{shown_now}");
    app.on(Msg::Event(0, event(1, "claude", true, by("qwen", "Did it."))));
    app.on(Msg::Event(0, event(1, "claude", true, text("All fixed."))));
    let after = shown(&mut app);
    let place = |t: &str| after.find(t).unwrap_or_else(|| panic!("{t}:\n{after}"));
    assert!(place("HAND worker") < place("qwen: Did it.") && place("qwen: Did it.") < place("claude: All fixed."));
    keys(&mut app, "3");
    assert!(shown(&mut app).contains("claude: do it"));
}

#[test]
fn scrolling_holds_still_while_new_text_arrives() {
    let mut app = open(150, 30, &[(1, "qwen", false, asked("go"))]);
    keys(&mut app, "3");
    let line = |i: usize| event(1, "qwen", false, text(&format!("line {i}\n")));
    (0..100).for_each(|i| drop(app.on(Msg::Event(0, line(i)))));
    assert!(shown(&mut app).contains("line 99"), "it follows the end");
    app.on(Msg::Key(Key::PageUp));
    let before = shown(&mut app);
    assert!(!before.contains("line 99") && before.contains("End follows live"));
    (100..150).for_each(|i| drop(app.on(Msg::Event(0, line(i)))));
    let row = |t: &str| t.lines().nth(12).unwrap().to_string();
    assert_eq!(row(&before), row(&shown(&mut app)));
    app.on(Msg::Key(Key::End));
    assert!(shown(&mut app).contains("line 149"));
}

#[test]
fn answers_elsewhere_are_counted_until_you_look() {
    let mut app = open(150, 40, &[]);
    let mut late = event(1, "qwen", false, ended(EndState::Done, "ok"));
    app.on(Msg::Event(0, late.clone()));
    assert!(app.unread.is_empty(), "that was before you opened it");
    late.time = NOW + 1;
    app.on(Msg::Event(0, late));
    assert!(shown(&mut app).contains("✉ 1 new"));
    keys(&mut app, "3");
    assert!(!shown(&mut app).contains("✉"));
    app.on(Msg::Event(7, event(2, "qwen", false, text("from a project that's no longer open"))));
    assert!(!shown(&mut app).contains("no longer open"));
}

/// Whatever the size, drawing must not fail, and nothing may stick out.
#[test]
fn every_size_works() {
    let long = "word ".repeat(200) + &"日本語".repeat(50);
    let events = [
        (1, "qwen", false, asked(&long)),
        (1, "qwen", false, text(&long)),
        (1, "qwen", false, tool(&long)),
        (2, "claude", true, asked("hi")),
        (2, "claude", true, text(&long)),
    ];
    for width in (1..200).step_by(7) {
        for height in 1..45 {
            let mut app = open(width, height, &events);
            for step in ["", "3", "p", "v", "e", "\n", "\nxyz"] {
                keys(&mut app, step);
                shown(&mut app);
            }
            app.on(Msg::Key(Key::Paste(long.clone())));
            shown(&mut app);
            app.on(Msg::Key(Key::Esc));
            keys(&mut app, "a");
            app.on(Msg::Answer(Purpose::Found, Ok(Reply::Found { found: found(&[(long.as_str(), None); 30]) })));
            app.on(Msg::Key(Key::End));
            shown(&mut app);
        }
    }
    let mut app = App::new(100, 30, None, None);
    assert!(shown(&mut app).contains("No projects yet"));
}

fn skill(name: &str, waiting: Option<&str>) -> SkillInfo {
    SkillInfo {
        name: name.into(),
        description: format!("about {name}"),
        waiting: waiting.map(Into::into),
        from: "qwen".into(),
        project: waiting.map(|_| "shop".into()),
        scripts: 1,
        version: 7,
        ..SkillInfo::default()
    }
}

#[test]
fn a_waiting_skill_is_read_before_it_is_shared() {
    let mut app = open(110, 24, &[]);
    let skills = vec![skill("tables", Some("in.shop.tables")), skill("coding", None)];
    app.on(Msg::Overview(Overview { skills, ..overview() }));
    assert!(shown(&mut app).contains("the skill tables waits for your approval (s)"));
    assert!(matches!(&keys(&mut app, "s")[..], [Do::Ask(Request::Skills, _)]));
    let text = shown(&mut app);
    for want in
        ["▶ [✓] tables  [WAITS FOR YOU: from qwen in shop]  1 script", "about tables", "coding", "+ Add from a folder or a git address"]
    {
        assert!(text.contains(want), "{want}:\n{text}");
    }
    assert_eq!(keys(&mut app, "\n"), [Do::Ask(Request::Skill { id: "in.shop.tables".into() }, Purpose::Skill)]);
    let mut lines: Vec<_> = (0..60).map(|i| (' ', format!("line {i}"))).collect();
    lines.push(('+', "the \u{1b}[2Jend".into()));
    let files = vec![SkillFile { path: "scripts/run.sh".into(), script: true, lines }];
    let mut skill = skill("tables", Some("in.shop.tables"));
    skill.warnings = vec!["SKILL.md has an email address".into()];
    app.on(Msg::Answer(Purpose::Skill, Ok(Reply::Skill { skill, files })));
    let text = shown(&mut app);
    for want in [
        "press y to share it",
        "! It has scripts: scripts/run.sh",
        "! SKILL.md has an email address",
        "── scripts/run.sh  (script)",
        "line 0",
    ] {
        assert!(text.contains(want), "{want}:\n{text}");
    }
    app.on(Msg::Key(Key::End));
    let text = shown(&mut app);
    assert!(text.contains("+ the [2Jend") && text.contains("100%") && !text.contains("line 0"), "{text}");
    let done = keys(&mut app, "y");
    assert!(matches!(&done[..], [Do::Ask(Request::ApproveSkill { id, version: 7 }, _)] if id == "in.shop.tables"), "{done:?}");
    // Back on the list, where only an approved one can be removed.
    assert!(shown(&mut app).contains("Skills that your agents share, and which are on in shop"));
    keys(&mut app, "r");
    assert!(app.confirm.is_none());
    keys(&mut app, "jr");
    assert_eq!(keys(&mut app, "y").len(), 1);
}

#[test]
fn the_folder_bobs_was_started_in_is_offered_first() {
    let start = |folder: &str| {
        let mut app = App::new(120, 30, None, Some(folder.into()));
        app.on(Msg::Overview(overview()));
        app
    };
    let mut app = start("/code/My Site");
    let text = shown(&mut app);
    assert!(text.contains("▶ + Use this folder") && text.contains("/code/My Site") && text.contains("+ Make a new folder"), "{text}");
    let todo = keys(&mut app, "\n");
    let [Do::Ask(Request::AddProject { project, create: false }, _)] = &todo[..] else { panic!("{todo:?}") };
    assert!(project.name == "my-site" && project.folder == "/code/My Site" && project.skills.is_empty(), "{project:?}");
    // The other rows still do what they say, and a later overview doesn't move the cursor.
    app.on(Msg::Key(Key::Down));
    app.on(Msg::Overview(overview()));
    assert!(shown(&mut app).contains("▶ + Open an existing folder"));
    app.on(Msg::Key(Key::Down));
    keys(&mut app, "\n");
    assert!(app.prompt.is_some_and(|p| matches!(p.what, crate::app::Typing::NewProject)));
    // Not for one that's a project already, is inside one, or holds one.
    for folder in ["/code/shop", "/code/shop/src", "/code"] {
        let mut app = start(folder);
        assert!(app.row == 0 && !shown(&mut app).contains("Use this folder"), "{folder}");
    }
}

#[test]
fn a_new_project_asks_for_agents_and_then_for_skills() {
    let mut app = app(120, 24);
    let mut all = Overview { skills: vec![skill("coding", None), skill("research", None)], ..overview() };
    app.on(Msg::Overview(all.clone()));
    app.on(Msg::Answer(Purpose::Show("shop".into()), Ok(Reply::Ok)));
    assert!(shown(&mut app).contains("Who works in this project?"));
    app.on(Msg::Key(Key::Esc));
    let text = shown(&mut app);
    assert!(text.contains("Which skills should agents use in shop?") && text.contains("▶ [ ] coding"), "{text}");
    let names = |n: &[&str]| n.iter().map(ToString::to_string).collect::<Vec<_>>();
    let is = |done: Vec<Do>, want: &[&str], turn: bool| matches!(&done[..], [Do::Ask(Request::SwitchSkills { project, names: n, on }, _)] if project == "shop" && *n == names(want) && *on == turn);
    assert!(is(keys(&mut app, " "), &["coding"], true));
    all.projects[0].project.skills = names(&["coding"]);
    app.on(Msg::Overview(all));
    let text = shown(&mut app);
    assert!(text.contains("[✓] coding") && text.contains("[ ] research"), "{text}");
    assert!(is(keys(&mut app, " "), &["coding"], false) && is(keys(&mut app, "a"), &["coding", "research"], true));
    // It asks only once.
    app.on(Msg::Key(Key::Esc));
    keys(&mut app, "a");
    app.on(Msg::Key(Key::Esc));
    assert!(app.skills.is_none());
}

#[test]
fn skills_can_be_added_from_what_is_installed_or_an_address() {
    let mut app = app(110, 24);
    keys(&mut app, "s");
    let here = Purpose::SkillOffers(None);
    assert_eq!(keys(&mut app, "\n"), [Do::Ask(Request::OfferSkills { place: None }, here.clone())]);
    assert!(shown(&mut app).contains("Looking..."));
    let offer = |name: &str, limited, problem: Option<&str>| SkillOffer {
        path: format!("/x/{name}"),
        name: name.into(),
        limited,
        problem: problem.map(Into::into),
        ..SkillOffer::default()
    };
    let offers = vec![offer("broken", false, Some("it has no description")), offer("pdf", true, None)];
    app.on(Msg::Answer(here, Ok(Reply::SkillOffers { offers })));
    let text = shown(&mut app);
    assert!(text.contains("pdf  licence limits copying") && text.contains("broken  can't be added"), "{text}");
    assert_eq!(keys(&mut app, "\n"), []);
    assert!(shown(&mut app).contains("it has no description."));
    let pdf = [Do::Ask(Request::AddSkill { path: "/x/pdf".into() }, Purpose::Skill)];
    assert_eq!(app.on(Msg::Key(Key::Click(5, PICK_TOP + 2))), pdf);
    let id = Some("added.pdf".to_string());
    let read = [Do::Ask(Request::Skill { id: "added.pdf".into() }, Purpose::Skill)];
    assert_eq!(app.on(Msg::Answer(Purpose::Skill, Ok(Reply::SkillAdded { id }))), read);

    app.on(Msg::Key(Key::Esc));
    let place = "https://github.com/a/b";
    assert!(keys(&mut app, "j").is_empty() && app.on(Msg::Key(Key::Paste(place.into()))).is_empty());
    let asked = keys(&mut app, "\n");
    let there = Purpose::SkillOffers(Some(place.into()));
    assert_eq!(asked, [Do::Ask(Request::OfferSkills { place: Some(place.into()) }, there.clone())]);
    app.on(Msg::Answer(there, Err("no such place".into())));
    let text = shown(&mut app);
    assert!(text.contains("no such place") && text.contains("+ Add from what's installed"), "{text}");
}

fn job(state: JobState, note: &str) -> Job {
    let step = |id: &str, kind, title: &str, state, runs: &[u64]| Step {
        id: id.into(),
        kind,
        title: title.into(),
        role: Role::Worker,
        task: String::new(),
        needs: Vec::new(),
        state,
        card: (!runs.is_empty()).then(|| "qwen".into()),
        failed: Vec::new(),
        runs: runs.to_vec(),
        report: String::new(),
        say: String::new(),
    };
    Job {
        id: 3,
        title: "Discounts".into(),
        asked: "Add discounts".into(),
        state,
        note: note.into(),
        created: NOW - 60_000,
        ended: 0,
        steps: vec![
            step("plan", StepKind::Plan, "Make a plan", StepState::Done, &[1]),
            step("1", StepKind::Work, "Change total()", StepState::Running, &[2]),
            step("finish", StepKind::Finish, "Report", StepState::Todo, &[]),
        ],
        answers: Vec::new(),
        restarts: 0,
    }
}

#[test]
fn a_job_shows_its_steps_and_what_happens_in_them() {
    let mut app = open(120, 30, &[]);
    keys(&mut app, "j");
    assert!(shown(&mut app).contains("None yet."));
    let start = Request::StartJob { project: "shop".into(), text: "Add discounts".into() };
    assert_eq!(keys(&mut app, "nAdd discounts\n"), [Do::Ask(start, Purpose::Job)]);
    let mut all = overview();
    all.projects[0].jobs = vec![job(JobState::Working, "")];
    app.on(Msg::Overview(all.clone()));
    for (run, what) in [(1, text("Here is the plan.")), (1, ended(EndState::Done, "")), (2, text("Changing it.")), (2, tool("cargo test"))]
    {
        app.on(Msg::Event(0, bobs_proto::Event { job: Some(3), ..event(run, "qwen", false, what) }));
    }
    assert!(shown(&mut app).contains("3 Discounts [WORKING: 1 of 3 steps done]"));
    app.on(Msg::Answer(Purpose::Job, Ok(Reply::Job { job: all.projects[0].jobs[0].clone() })));
    let text = shown(&mut app);
    for want in
        ["✓ Make a plan  qwen", "▶ ● Change total()  qwen is working", "· Report  to do", "Changing it.", "Qwen: run_shell: cargo test"]
    {
        assert!(text.contains(want), "{want}:\n{text}");
    }
    app.on(Msg::Key(Key::Up));
    let text = shown(&mut app);
    assert!(text.contains("Here is the plan.") && !text.contains("Changing it."), "{text}");

    all.projects[0].jobs = vec![job(JobState::NeedsYou, "Which currency?")];
    app.on(Msg::Overview(all));
    let text = shown(&mut app);
    assert!(text.contains("job 3 in shop needs you (j)") && text.contains("Which currency?"), "{text}");
    let answer = Request::ResumeJob { project: "shop".into(), job: 3, answer: "euros".into() };
    assert_eq!(keys(&mut app, "\neuros\n"), [Do::Ask(answer, Purpose::Job)]);
    assert!(matches!(&keys(&mut app, "x")[..], [Do::Ask(Request::StopJob { job: 3, .. }, _)]));
    app.on(Msg::Key(Key::Esc));
    app.on(Msg::Key(Key::Esc));
    // A job's messages aren't in the card's own chat.
    app.on(Msg::Key(Key::Down));
    app.on(Msg::Key(Key::Down));
    let text = shown(&mut app);
    assert!(text.contains("CHAT // QWEN") && !text.contains("Changing it."), "{text}");
}

#[test]
fn the_memory_can_be_read_and_changed() {
    let mut app = open(120, 24, &[]);
    let ask = |change| [Do::Ask(Request::Memory { project: "shop".into(), change }, Purpose::Memory)];
    assert_eq!(keys(&mut app, "m"), ask(None));
    let note = |name: &str, text: &str, retired: Option<&str>| MemoryEntry {
        name: name.into(),
        kind: MemoryKind::Lesson,
        text: text.into(),
        by: "qwen".into(),
        from: "job 3".into(),
        date: "2026-12-24".into(),
        pinned: name == "db",
        retired: retired.map(Into::into),
    };
    let entries = vec![note("db", "Run make db first.", None), note("old", "It was slow.", Some("not any more"))];
    app.on(Msg::Answer(Purpose::Memory, Ok(Reply::Memory { entries })));
    let text = shown(&mut app);
    assert!(
        text.contains("▶ LESSON  qwen, job 3  2026-12-24  [PINNED]") && text.contains("Run make db first.") && !text.contains("slow"),
        "{text}"
    );
    assert_eq!(keys(&mut app, "p"), ask(Some(MemoryChange::Pin { name: "db".into(), on: false })));
    assert_eq!(
        keys(&mut app, "\n Really.\n"),
        ask(Some(MemoryChange::Edit { name: "db".into(), text: "Run make db first. Really.".into() }))
    );
    let add = MemoryChange::Add { kind: MemoryKind::Convention, text: "Use tabs".into() };
    assert_eq!(keys(&mut app, "nUse tabs\n"), ask(Some(add)));
    keys(&mut app, "u");
    assert!(shown(&mut app).contains("[RETIRED: not any more]"));
    app.on(Msg::Key(Key::Down));
    assert_eq!(keys(&mut app, "r"), ask(Some(MemoryChange::Restore { name: "old".into() })));
}

fn offer(model: Option<&str>, name: &str) -> ModelOffer {
    ModelOffer { model: model.map(Into::into), name: name.into(), ..ModelOffer::default() }
}

fn changes(todo: &[Do]) -> (&str, &CardKind, &str) {
    let [Do::Ask(Request::ChangeCard { card, kind }, Purpose::Tell(done) | Purpose::Changed { done, .. })] = todo else {
        panic!("{todo:?}")
    };
    (card, kind, done)
}

#[test]
fn w_swaps_a_cards_model() {
    let mut app = open(120, 30, &[]);
    keys(&mut app, "w");
    assert!(app.swap.is_none(), "Everyone has no model");
    app.on(Msg::Key(Key::Down));
    let asks = keys(&mut app, "w");
    let [Do::Ask(Request::CardModels { card }, purpose)] = &asks[..] else { panic!("{asks:?}") };
    assert_eq!(card, "claude");
    assert!(shown(&mut app).contains("Asking which models"));
    // An answer about another card isn't for this list.
    app.on(Msg::Answer(Purpose::Offers("codex".into()), Ok(Reply::CardModels { offers: vec![offer(Some("gpt"), "GPT")] })));
    assert!(!shown(&mut app).contains("GPT"));
    let offers = vec![offer(Some("opus"), "Opus 5.6"), offer(None, "Default"), offer(Some("haiku"), "Haiku 5.5")];
    app.on(Msg::Answer(purpose.clone(), Ok(Reply::CardModels { offers: offers.clone() })));
    let text = shown(&mut app);
    for want in ["Which model should claude run on?  Now: Claude Code", "  [ ] Opus 5.6", "▶ [✓] Default", "Type a model's name"] {
        assert!(text.contains(want), "{want}:\n{text}");
    }
    assert_eq!(keys(&mut app, "\n"), [], "it runs on that already");
    assert!(app.swap.is_none());

    // While it works, it says when the swap counts.
    let mut busy = overview();
    busy.projects[1].running =
        vec![Running { project: "blog".into(), agent: "claude".into(), run: 1, changes: true, everyone: false, job: None }];
    app.on(Msg::Overview(busy));
    keys(&mut app, "w");
    app.on(Msg::Answer(purpose.clone(), Ok(Reply::CardModels { offers: offers.clone() })));
    let y = shown(&mut app).lines().position(|l| l.contains("Haiku")).unwrap();
    let todo = app.on(Msg::Key(Key::Click(9, y)));
    let (card, kind, done) = changes(&todo);
    assert_eq!((card, kind), ("claude", &CardKind::ClaudeCode(Subscription { model: Some("haiku".into()), program: None })));
    assert!(done.contains("claude now runs on haiku. It finishes"), "{done}");

    // One that isn't listed can be typed, also when the list couldn't be had.
    keys(&mut app, "w");
    app.on(Msg::Answer(purpose.clone(), Err("not signed in".into())));
    assert!(shown(&mut app).contains("not signed in"));
    keys(&mut app, "\n");
    assert!(shown(&mut app).contains("model's name ❯"));
    let todo = keys(&mut app, "claude-new\n");
    assert!(matches!(changes(&todo).1, CardKind::ClaudeCode(s) if s.model.as_deref() == Some("claude-new")));
}

#[test]
fn a_card_the_guide_is_using_finishes_first_too() {
    let mut app = open(120, 30, &[]);
    let mut busy = overview();
    busy.guide.running =
        vec![Running { project: "@guide".into(), agent: "claude".into(), run: 1, changes: false, everyone: true, job: None }];
    app.on(Msg::Overview(busy));
    app.on(Msg::Key(Key::Down));
    let asks = keys(&mut app, "w");
    let [Do::Ask(Request::CardModels { card }, purpose)] = &asks[..] else { panic!("{asks:?}") };
    assert_eq!(card, "claude");
    app.on(Msg::Answer(purpose.clone(), Ok(Reply::CardModels { offers: vec![offer(Some("opus"), "Opus 5.6")] })));
    let todo = keys(&mut app, "\n");
    let (_, _, done) = changes(&todo);
    assert!(done.contains("It finishes what it's doing"), "{done}");
}

#[test]
fn a_card_at_openrouter_can_get_another_model() {
    let mut app = open(120, 30, &[]);
    let mut all = overview();
    let settings = OpenRouter { model: "acme/llama-9b".into(), context: 9_000, ..OpenRouter::default() };
    all.cards.iter_mut().find(|c| c.card.name == "claude").unwrap().card.kind = CardKind::OpenRouter(Box::new(settings));
    app.on(Msg::Overview(all));
    app.on(Msg::Key(Key::Down));
    keys(&mut app, "w");
    let offers = vec![offer(Some("acme/tiny"), "Tiny"), offer(Some("acme/llama-9b"), "Llama")];
    app.on(Msg::Answer(Purpose::Offers("claude".into()), Ok(Reply::CardModels { offers })));
    let text = shown(&mut app);
    assert!(text.contains("▶ [✓] Llama") && text.contains("Type a model's name"), "{text}");
    let todo = keys(&mut app, "k\n");
    let (_, kind, done) = changes(&todo);
    // The daemon finds out what it can take.
    assert!(matches!(kind, CardKind::OpenRouter(s) if s.model == "acme/tiny" && s.context == 0));
    assert_eq!(done, "claude now runs on acme/tiny.");
    app.on(Msg::Answer(Purpose::Changed { card: "claude".into(), done: done.into() }, Ok(Reply::Ok)));
    // What providers may do is typed after the model.
    keys(&mut app, "w");
    app.on(Msg::Answer(Purpose::Offers("claude".into()), Err("off".into())));
    let todo = keys(&mut app, "\nacme/keeps --may-keep\n");
    let (_, kind, done) = changes(&todo);
    assert!(matches!(kind, CardKind::OpenRouter(s) if s.model == "acme/keeps" && s.data == Data::MayKeep));
    assert_eq!(done, "claude now runs on acme/keeps (may keep your work).");
}

#[test]
fn nothing_overtakes_a_change_at_openrouter() {
    let mut app = open(120, 30, &[]);
    let mut all = overview();
    let settings = OpenRouter { model: "acme/keeps".into(), context: 9_000, data: Data::MayTrain, ..OpenRouter::default() };
    all.cards.iter_mut().find(|c| c.card.name == "claude").unwrap().card.kind = CardKind::OpenRouter(Box::new(settings));
    app.on(Msg::Overview(all));
    app.on(Msg::Key(Key::Down));
    // The choice shows in full, also on a screen this wide.
    assert!(shown(&mut app).contains("DATA  may keep your work and train on it"), "{}", shown(&mut app));
    keys(&mut app, "w");
    app.on(Msg::Answer(Purpose::Offers("claude".into()), Err("off".into())));
    let todo = keys(&mut app, "\nacme/tiny --keep-nothing\n");
    let [Do::Ask(Request::ChangeCard { .. }, purpose)] = &todo[..] else { panic!("{todo:?}") };
    // The owner just took something back, so a message must not go out under the old terms. It isn't lost either.
    assert_eq!(keys(&mut app, "\nsecret plans\n"), []);
    let text = shown(&mut app);
    assert!(text.contains("claude is still being changed") && text.contains("❯ secret plans"), "{text}");
    app.on(Msg::Key(Key::Esc));
    // Others go on, and so does stopping.
    app.on(Msg::Key(Key::Down));
    assert!(matches!(&keys(&mut app, "\nhi\n")[..], [Do::Ask(Request::Send { card, .. }, _)] if card != "claude"));
    app.on(Msg::Key(Key::Up));
    // The same card can't be changed again meanwhile, or the older choice could arrive last and stay.
    keys(&mut app, "w");
    app.on(Msg::Answer(Purpose::Offers("claude".into()), Err("off".into())));
    assert_eq!(keys(&mut app, "\nacme/tiny --may-train\n"), []);
    // Nor can a job start or go on, whichever way it's asked for.
    assert!(app.overtakes(Typing::Job));
    let mut stopped = app.overview.clone();
    stopped.projects[0].jobs = vec![job(JobState::Stopped, "")];
    app.on(Msg::Overview(stopped));
    assert_eq!(keys(&mut app, "jr"), []);
    app.on(Msg::Key(Key::Esc));
    // Whatever came of it, now it can be sent.
    app.on(Msg::Answer(purpose.clone(), Err("no internet".into())));
    assert!(!app.overtakes(Typing::Job));
    assert!(matches!(&keys(&mut app, "jr")[..], [Do::Ask(Request::ResumeJob { job: 3, .. }, _)]));
    app.on(Msg::Key(Key::Esc));
    assert!(matches!(&keys(&mut app, "\nsecret plans\n")[..], [Do::Ask(Request::Send { card, .. }, _)] if card == "claude"));
}

#[test]
fn the_first_card_that_is_asked_for_leads() {
    let mut app = open(120, 30, &[]);
    app.overview.cards.clear();
    keys(&mut app, "a");
    app.on(Msg::Key(Key::Paste("openrouter acme/llama-9b".into())));
    let todo = keys(&mut app, "\n");
    let [Do::Ask(_, purpose)] = &todo[..] else { panic!("{todo:?}") };
    // That takes a moment, and the daemon makes the first one that arrives the lead.
    app.on(Msg::Key(Key::Paste("claude".into())));
    assert_eq!(keys(&mut app, "\n"), []);
    assert!(shown(&mut app).contains("llama is still being added"));
    // Another one at OpenRouter could be faster as well. What was typed stays.
    app.on(Msg::Key(Key::Paste("openrouter acme/llama-9b".into())));
    assert_eq!(keys(&mut app, "\n"), []);
    assert!(shown(&mut app).contains("❯ openrouter acme/llama-9b"));
    app.on(Msg::Key(Key::Esc));
    app.on(Msg::Answer(purpose.clone(), Ok(Reply::Ok)));
    app.on(Msg::Key(Key::Paste("claude".into())));
    assert_eq!(adds(&keys(&mut app, "\n")).name, "claude");
}

#[test]
fn a_choice_about_providers_is_never_guessed() {
    let read = crate::app::at_openrouter;
    assert_eq!(read(" acme/x --may-keep 32,000 "), Ok(("acme/x".into(), Some(32_000), Some(Data::MayKeep))));
    for wrong in
        ["acme/x --may-keep --may-train", "acme/x --keep-nothing --may-keep", "acme/x may-train", "acme/x --may-kepe", "--may-keep"]
    {
        assert!(read(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn a_model_server_card_can_move_to_another_server() {
    let mut app = open(120, 30, &[]);
    let (here, there) = ("http://localhost:1/v1", "http://127.0.0.1:2/v1");
    let at = |model: &str, context, url: &str| Offered { model: model.into(), context }.at(url);
    let offers = vec![at("qwen3.5-122b", Some(9000), here), at("gemma", Some(40_000), there), at("tiny", None, there)];
    keys(&mut app, "3w");
    let purpose = Purpose::Offers("qwen".into());
    let show = |app: &mut App| {
        keys(app, "w");
        app.on(Msg::Answer(purpose.clone(), Ok(Reply::CardModels { offers: offers.clone() })));
        shown(app)
    };
    keys(&mut app, "w");
    let text = show(&mut app);
    for want in ["▶ [✓] qwen3.5-122b", "[ ] gemma", "40000 tokens of context", "Type or paste a server's address"] {
        assert!(text.contains(want), "{want}:\n{text}");
    }
    let todo = keys(&mut app, "j\n");
    let CardKind::ModelServer(server) = changes(&todo).1 else { panic!() };
    // 100 was the owner's own choice, so it stays.
    assert_eq!((server.url.as_str(), server.context, server.max_tokens), (there, 40_000, Some(100)));
    // Without a context size, it asks for that.
    show(&mut app);
    assert_eq!(keys(&mut app, "jj\n"), []);
    assert_eq!(keys(&mut app, "x\n"), []);
    app.on(Msg::Key(Key::Ctrl('w')));
    let todo = keys(&mut app, "32768\n");
    assert!(matches!(changes(&todo).1, CardKind::ModelServer(s) if s.model == "tiny" && s.context == 32_768));
    // Another server's address: what it has joins the list.
    show(&mut app);
    let asks = app.on(Msg::Key(Key::Paste("10.0.0.5:8001\n".into())));
    assert_eq!(asks, []);
    let asks = keys(&mut app, "\n");
    let [Do::Ask(Request::Models { url }, purpose)] = &asks[..] else { panic!("{asks:?}") };
    assert_eq!(url, "http://10.0.0.5:8001/v1");
    let models = ["a", "b"].map(|m| Offered { model: m.into(), context: Some(8000) }).to_vec();
    assert_eq!(app.on(Msg::Answer(purpose.clone(), Ok(Reply::Models { models }))), []);
    let todo = keys(&mut app, "\n");
    assert!(matches!(changes(&todo).1, CardKind::ModelServer(s) if s.model == "a" && s.url == *url));
}

#[test]
fn a_long_list_of_openrouter_models_keeps_the_last_row_reachable() {
    let mut app = open(80, 14, &[]);
    let mut all = overview();
    let settings = OpenRouter { model: "acme/start".into(), context: 9_000, ..OpenRouter::default() };
    all.cards.iter_mut().find(|c| c.card.name == "claude").unwrap().card.kind = CardKind::OpenRouter(Box::new(settings));
    app.on(Msg::Overview(all));
    app.on(Msg::Key(Key::Down));
    keys(&mut app, "w");
    let offers: Vec<ModelOffer> = (0..220)
        .map(|i| ModelOffer {
            model: Some(format!("acme/m{i}")),
            name: format!("A very long model name that goes on and on, number {i}"),
            about: "64000 tokens of context, $0.30 in and $0.00 out for a million tokens".into(),
            ..ModelOffer::default()
        })
        .collect();
    app.on(Msg::Answer(Purpose::Offers("claude".into()), Ok(Reply::CardModels { offers })));
    let text = shown(&mut app);
    assert!(text.contains("Which model should claude run on?"), "{text}");
    assert!(text.contains("number 0"), "{text}");
    // The window follows the cursor to the end of a list longer than the screen.
    app.on(Msg::Key(Key::End));
    let text = shown(&mut app);
    assert!(text.contains("number 219") && text.contains("Type a model's name"), "{text}");
    // The last row is the one for a name that isn't listed, and it asks for a model's name.
    assert!(keys(&mut app, "\n").is_empty());
    let text = shown(&mut app);
    assert!(text.contains("model's name"), "{text}");
    let todo = keys(&mut app, "acme/new\n");
    let (card, kind, done) = changes(&todo);
    assert!(matches!(kind, CardKind::OpenRouter(s) if s.model == "acme/new" && s.context == 0), "{kind:?}");
    assert_eq!((card, done), ("claude", "claude now runs on acme/new."));
}

#[test]
fn the_empty_board_names_the_kinds_of_card_it_can_have() {
    let mut app = app(120, 30);
    app.overview.cards.clear();
    let _ = keys(&mut app, "\n"); // open the project
    app.on(Msg::Key(Key::Esc)); // close the picker that opens by itself
    let text = shown(&mut app);
    assert!(text.contains("No cards yet."), "{text}");
    assert!(text.contains("OpenRouter"), "the board's own words list the kinds of card and leave OpenRouter out:\n{text}");
}

#[test]
fn the_add_picker_says_how_to_add_a_card_at_openrouter() {
    let mut app = app(120, 30);
    let _ = keys(&mut app, "\n"); // open the project
    let _ = keys(&mut app, "a"); // add cards
    let text = shown(&mut app);
    assert!(text.contains("Type or paste a server's address"), "{text}");
    // The one row you have to use to add an OpenRouter card (USING.md: "press a, last row, ...") never says so.
    assert!(text.contains("or openrouter and a model"), "the only row that adds an OpenRouter card never mentions it:\n{text}");
}

/// The board as it starts with the guide.
fn with_guide(width: usize, cards: bool) -> (App, Vec<Do>) {
    let mut app = App::new(width, 40, None, Some("/tmp/here".into()));
    app.now = NOW;
    let mut all = overview();
    all.guide.on = true;
    if !cards {
        all.cards.clear();
    }
    let todo = app.on(Msg::Overview(all));
    (app, todo)
}

fn told(text: &str) -> Vec<Do> {
    let folder = Some("/tmp/here".into());
    vec![Do::Ask(Request::Guide { text: text.into(), folder, follow: false }, Purpose::Tell(String::new()))]
}

#[test]
fn the_guide_is_there_to_talk_to_from_the_start() {
    let (mut app, todo) = with_guide(150, true);
    assert_eq!(todo, [Do::Open("@guide".into())]);
    let shows = shown(&mut app);
    for want in ["1 shop [IDLE]", "+ Use this folder", " GUIDE ", "Tell me what you want to work on", "▸ guide ❯", "↑↓ your projects"]
    {
        assert!(shows.contains(want), "{want}:\n{shows}");
    }
    // No key comes first, and it stays a conversation.
    assert_eq!(keys(&mut app, "quite a big garden\n"), told("quite a big garden"));
    let say = |app: &mut App, what| app.on(Msg::Event(0, event(1, "claude", true, what)));
    say(&mut app, asked("quite a big garden"));
    say(&mut app, text("I'll make it.\nPROJECT garden: ~/garden\nCARDS claude (lead)"));
    let shows = shown(&mut app);
    assert!(shows.contains("claude: I'll make it.") && !shows.contains("PROJECT") && shows.contains("▸ guide ❯"), "{shows}");
    say(&mut app, What::Note { text: "Type yes to go ahead.".into() });
    say(&mut app, ended(EndState::Done, "I'll make it."));
    let shows = shown(&mut app);
    assert!(shows.contains("claude: I'll make it.") && shows.contains("bobs: Type yes to go ahead."), "{shows}");

    // With nothing typed, the arrows and Enter are for the projects.
    app.on(Msg::Key(Key::Up));
    app.on(Msg::Key(Key::Up));
    assert!(app.prompt.is_none() && shown(&mut app).contains("t tell the guide"));
    assert_eq!(app.on(Msg::Key(Key::Enter)), [Do::Open("shop".into())]);
    // Going back shows it again.
    assert_eq!(app.on(Msg::Key(Key::Esc)), [Do::Open("@guide".into())]);
    assert!(app.prompt.is_some());
}

#[test]
fn what_the_guide_sets_up_opens_by_itself() {
    let garden = |app: &App| {
        let mut all = app.overview.clone();
        all.projects.push(ProjectState {
            project: Project { name: "garden".into(), ..all.projects[0].project.clone() },
            ..all.projects[0].clone()
        });
        all
    };
    let opened = |time| Event { time, ..event(1, "claude", true, What::Opened { project: "garden".into() }) };
    let (mut app, _) = with_guide(150, true);
    // What it did before you came opens nothing.
    assert_eq!(app.on(Msg::Event(0, opened(NOW - 1))), []);
    // The list of projects can come later than the news.
    assert_eq!(app.on(Msg::Event(0, opened(NOW + 1))), []);
    let all = garden(&app);
    assert_eq!(app.on(Msg::Overview(all.clone())), [Do::Open("garden".into())]);
    assert_eq!((app.selected.as_str(), app.prompt.is_none()), ("claude", true));

    // But never while you're typing.
    let (mut app, _) = with_guide(150, true);
    app.on(Msg::Overview(all));
    keys(&mut app, "and");
    assert_eq!(app.on(Msg::Event(0, opened(NOW + 1))), []);
    assert!(app.project.is_none() && shown(&mut app).contains("garden is ready."));
}

#[test]
fn hints_are_whole_and_a_bare_enter_stays_with_the_guide() {
    for width in [44, 58, 66, 74, 80] {
        let (mut app, _) = with_guide(width, true);
        app.on(Msg::Key(Key::Enter));
        assert!(app.prompt.is_some());
        let text = shown(&mut app);
        let last = text.lines().last().unwrap().trim_end();
        assert!(["work on?", "your projects", "Esc keys"].iter().any(|end| last.ends_with(end)), "{width}: {last}");
    }
    assert!(shown(&mut app(100, 24)).contains("q quit  g guide on"));
}

#[test]
fn what_you_are_looking_at_isnt_taken_over() {
    for key in ["s", "a", "r"] {
        let (mut app, _) = with_guide(150, true);
        app.on(Msg::Key(Key::Esc));
        app.row = 0;
        keys(&mut app, key);
        let mut all = app.overview.clone();
        let project = Project { name: "garden".into(), ..all.projects[0].project.clone() };
        all.projects.push(ProjectState { project, ..all.projects[0].clone() });
        app.on(Msg::Event(0, Event { time: NOW + 1, ..event(1, "claude", true, What::Opened { project: "garden".into() }) }));
        assert_eq!(app.on(Msg::Overview(all)), []);
        assert!(app.project.is_none() && (app.skills.is_some() || app.browser.is_some() || app.confirm.is_some()), "{key}");
    }
}

#[test]
fn a_project_you_are_in_isnt_taken_over() {
    let opened = |time| Event { time, ..event(1, "claude", true, What::Opened { project: "garden".into() }) };
    let (mut app, _) = with_guide(150, true);
    // The guide has set garden up, and the list of projects hasn't come yet.
    app.on(Msg::Event(0, opened(NOW + 1)));
    // Meanwhile you go into shop.
    app.on(Msg::Key(Key::Esc));
    app.on(Msg::Key(Key::Up));
    app.on(Msg::Key(Key::Up));
    assert_eq!(app.on(Msg::Key(Key::Enter)), [Do::Open("shop".into())]);
    // Then the list comes, with garden in it. It waits there until you go back.
    let mut all = app.overview.clone();
    all.projects
        .push(ProjectState { project: Project { name: "garden".into(), ..all.projects[0].project.clone() }, ..all.projects[0].clone() });
    assert_eq!(app.on(Msg::Overview(all)), []);
    assert_eq!(app.project.as_deref(), Some("shop"));
}

#[test]
fn the_first_card_is_chosen_before_there_is_a_guide() {
    let (mut app, todo) = with_guide(150, false);
    assert_eq!(todo, [Do::Open("@guide".into()), Do::Ask(Request::Discover, Purpose::Found)]);
    app.on(Msg::Answer(Purpose::Found, Ok(Reply::Found { found: found(&[]) })));
    let text = shown(&mut app);
    assert!(text.contains("Who should help you set things up?") && text.contains("▶ [ ] Claude Code"), "{text}");
    // Nothing here is switched on or off: you pick the one that helps you set things up.
    assert!(text.contains("⏎ pick one") && !text.contains("switch on/off"), "{text}");
    assert_eq!(adds(&keys(&mut app, "\n")).name, "claude");
    let mut all = overview();
    all.guide.on = true;
    app.on(Msg::Overview(all));
    assert_eq!(keys(&mut app, "hi\n"), told("hi"));
}

#[test]
fn a_click_on_the_guide_in_a_narrow_window_isnt_for_the_list() {
    // The guide has the whole screen there, so nothing on it is the list underneath.
    let (mut app, _) = with_guide(80, true);
    assert_eq!(app.on(Msg::Key(Key::Click(10, 12))), []);
    assert!(app.project.is_none() && app.prompt.is_some());
    // Next to the list, a click on it goes there.
    let (mut app, _) = with_guide(150, true);
    assert_eq!(app.on(Msg::Key(Key::Click(10, 7))), []);
    assert_eq!(app.row, 0);
}

#[test]
fn the_list_next_to_the_guide_leaves_out_what_doesnt_fit() {
    let (mut app, _) = with_guide(100, true);
    let text = shown(&mut app);
    // A short row still says how long ago; a long one leaves that out, rather than have it cut in half.
    assert!(text.contains("1 shop [IDLE]  1m 30s ago"), "{text}");
    let blog = text.lines().find(|l| l.contains("2 blog")).unwrap_or_default();
    assert!(!blog.contains("1m 30s ag"), "{blog}");
}

#[test]
fn the_guides_keys_show_whole_at_any_width() {
    let whats =
        ["select", "open", "tell the guide", "guide off", "quit", "stop it", "clear", "open a folder", "new folder", "skills", "from list"];
    for width in [80, 100, 140] {
        let (mut app, _) = with_guide(width, true);
        app.on(Msg::Key(Key::Esc));
        let text = shown(&mut app);
        let keys = text.lines().last().unwrap_or_default();
        assert!(keys.contains("t tell the guide") && keys.contains("g guide off") && keys.contains("q quit"), "{width}: {keys}");
        assert!(whats.iter().any(|w| keys.trim_end().ends_with(w)), "{width}: {keys}");
    }
}

#[test]
fn the_guide_can_be_switched_on_and_off() {
    let mut app = app(120, 30);
    let text = shown(&mut app);
    assert!(text.contains("g guide on") && !text.contains(" GUIDE "), "{text}");
    assert!(matches!(&keys(&mut app, "g")[..], [Do::Ask(Request::Guided { on: true }, _)]));
    let mut all = overview();
    all.guide.on = true;
    all.guide.asks = true;
    assert_eq!(app.on(Msg::Overview(all)), [Do::Open("@guide".into())]);
    assert!(shown(&mut app).contains("the guide waits for your yes"));
    app.on(Msg::Key(Key::Esc));
    assert!(matches!(&keys(&mut app, "g")[..], [Do::Ask(Request::Guided { on: false }, _)]));
    app.on(Msg::Overview(overview()));
    assert!(app.prompt.is_none() && !shown(&mut app).contains(" GUIDE "));

    // In a narrow window they take turns.
    let (mut app, _) = with_guide(80, true);
    let text = shown(&mut app);
    assert!(text.contains(" GUIDE ") && !text.contains("/code/shop"), "{text}");
    app.on(Msg::Key(Key::Esc));
    let text = shown(&mut app);
    assert!(!text.contains(" GUIDE ") && text.contains("/code/shop"), "{text}");
}
