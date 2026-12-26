//! What the guide wants set up. It says so in lines at the end of its answer, such as `PROJECT shop: ~/code/shop`.
//! Plain text works the same for every kind of agent.

use crate::{Role, valid_name};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetUp {
    /// New cards: a name, and what it runs on.
    pub add: Vec<(String, String)>,
    /// Empty if it's only about cards.
    pub project: String,
    pub folder: Option<String>,
    /// Who works there and as what. None leaves that as it is, or as it usually is for a new project.
    pub cards: Option<Vec<(String, Vec<Role>)>>,
    /// The skills that are on, in the same way.
    pub skills: Option<Vec<String>>,
    /// The first message to the lead. Empty if no work should start, None if the setup doesn't say.
    pub first: Option<String>,
}

/// Marks a model puts around a name, card, role or skill. Never `-`, `#` or `>`, which can belong to the text.
const WRAP: [char; 6] = [' ', '\t', '*', '`', '"', '\''];
const PAIRS: [&str; 5] = ["**", "*", "`", "\"", "'"];

/// Take a matching pair of such marks off both ends, if that mark isn't used inside.
fn unwrap(text: &str) -> &str {
    let mut s = text.trim();
    for mark in PAIRS {
        if let Some(inner) = s.strip_prefix(mark).and_then(|s| s.strip_suffix(mark))
            && !inner.is_empty()
            && !inner.contains(mark)
        {
            s = inner.trim();
        }
    }
    s
}

/// A line without what makes it a list item, a heading or a quote.
fn plain(line: &str) -> &str {
    let line = line.trim().trim_start_matches([' ', '\t', '-', '>', '#', '•']);
    let line = line.strip_prefix("* ").unwrap_or(line).trim_start();
    let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
    rest.strip_prefix(['.', ')']).filter(|_| rest.len() < line.len()).unwrap_or(line).trim_start()
}

/// The word that a line starts with, the rest of it, and any opening mark that still needs its close.
fn word(line: &str) -> Option<(&'static str, &str, Option<&'static str>)> {
    let line = plain(line);
    let (line, open) = PAIRS.into_iter().find_map(|m| line.strip_prefix(m).map(|r| (r, Some(m)))).unwrap_or((line, None));
    ["ADD", "PROJECT", "CARDS", "SKILLS", "FIRST"].into_iter().find_map(|w| {
        let rest = line.strip_prefix(w)?;
        let (rest, open) = match open {
            // `**PROJECT** shop` or `**PROJECT:** shop`
            Some(m) if rest.starts_with(m) => (rest.strip_prefix(m).unwrap_or(rest), None),
            Some(m) if rest.starts_with(':') && rest[1..].starts_with(m) => (&rest[1 + m.len()..], None),
            // `**PROJECT shop**` or `` `PROJECT shop` `` (closing mark at the end of the line)
            Some(m) if rest.ends_with(m) && !rest[..rest.len() - m.len()].contains(m) => (&rest[..rest.len() - m.len()], None),
            other => (rest, other),
        };
        let ok = rest.starts_with([' ', '\t', ':']) || (w == "FIRST" && rest.is_empty());
        ok.then(|| (w, rest.trim_start_matches([' ', '\t', ':']), open))
    })
}

/// `name: rest`, or `name ~/folder`. `open` is a mark opened before the keyword that wasn't closed yet.
fn named<'a>(text: &'a str, open: Option<&'static str>) -> (String, &'a str) {
    let folder = |(name, rest): &(&str, &str)| !name.contains(':') && rest.trim_start().starts_with(['~', '/']);
    let (name, rest) = text.split_once([' ', '\t']).filter(folder).or_else(|| text.split_once(':')).unwrap_or((text, ""));
    let opened = open.or_else(|| PAIRS.into_iter().find(|m| name.trim_start().starts_with(m)));
    let rest = opened.and_then(|m| rest.strip_prefix(m)).unwrap_or(rest);
    (name.trim_matches(WRAP).to_lowercase(), unwrap(rest))
}

/// A line that only closes a code block (` ``` ` or longer).
fn is_closing_fence(line: &str) -> bool {
    let line = line.trim();
    line.len() >= 3 && line.bytes().all(|b| b == b'`')
}

/// Whether the setup starts at this line. A heading such as PROJECT PLAN: START SMALL is only talk.
fn starts(line: &str) -> bool {
    word(line).is_some_and(|(what, rest, open)| {
        let (name, on) = named(rest, open);
        let meant = match what {
            "ADD" => !on.is_empty(),
            "PROJECT" => on.starts_with(['~', '/']),
            _ => return false,
        };
        valid_name(&name) && (meant || rest.contains(&name))
    })
}

/// Split an answer into what's for the owner, and the lines about what to set up.
pub fn split_setup(answer: &str) -> (&str, &str) {
    let mut at = 0;
    for line in answer.split_inclusive('\n') {
        if starts(line) {
            let (said, lines) = answer.split_at(at);
            let said = said.trim_end();
            // Some models put the lines in a code block.
            let said = said.rsplit_once('\n').filter(|(_, last)| last.trim_start().starts_with("```")).map_or(said, |(before, _)| before);
            return (if said.trim_start().starts_with("```") && !said.contains('\n') { "" } else { said.trim_end() }, lines);
        }
        at += line.len();
    }
    (answer, "")
}

impl SetUp {
    pub fn read(lines: &str) -> Result<Self, String> {
        let mut s = SetUp::default();
        let mut all = lines.lines();
        while let Some(line) = all.next() {
            let Some((what, rest, open)) = word(line) else { continue };
            if matches!(what, "CARDS" | "SKILLS") && rest.ends_with(',') {
                return Err(format!("everything for {what} has to be on one line"));
            }
            match what {
                "ADD" => {
                    let (name, on) = named(rest, open);
                    s.add.push((name, on.into()));
                }
                "PROJECT" if !s.project.is_empty() => return Err("only one project at a time".into()),
                "PROJECT" => {
                    let (name, folder) = named(rest, open);
                    if folder.is_empty() && !rest.contains(&name) {
                        continue; // a heading
                    }
                    s.project = name;
                    s.folder = Some(folder.to_string()).filter(|f| !f.is_empty());
                }
                "CARDS" => s.cards = Some(cards(rest)?),
                "SKILLS" => {
                    let names = rest.split(',').map(|n| n.trim_matches(WRAP).trim_start_matches('/').to_lowercase());
                    s.skills = Some(names.filter(|n| !n.is_empty() && n != "none").collect());
                }
                // Everything that's left is the message.
                _ => {
                    let mut more: Vec<_> = [rest].into_iter().chain(all.by_ref()).collect();
                    while more.last().is_some_and(|l| l.trim().is_empty()) {
                        more.pop();
                    }
                    // Drop the closing mark of a code block put around all the lines, but keep a balanced one inside FIRST.
                    let fences = more.iter().filter(|l| l.trim_start().starts_with("```")).count();
                    if fences % 2 == 1 && more.last().copied().is_some_and(is_closing_fence) {
                        more.pop();
                    }
                    let text = more.join("\n").trim().to_string();
                    s.first =
                        Some(if text.trim_matches(WRAP).trim_end_matches('.').eq_ignore_ascii_case("none") { String::new() } else { text });
                }
            }
        }
        Ok(s)
    }
}

/// `claude (lead, reviewer), qwen (worker)`
fn cards(text: &str) -> Result<Vec<(String, Vec<Role>)>, String> {
    let mut inside = false;
    let split = |c: char| {
        inside = if inside { c != ')' } else { c == '(' };
        c == ',' && !inside
    };
    let mut out = Vec::new();
    for part in text.split(split) {
        let (name, roles) = part.split_once(['(', ':']).unwrap_or((part, ""));
        let name = name.trim_matches(WRAP).to_lowercase();
        let name = name.strip_prefix("and ").unwrap_or(&name).trim_matches(WRAP).to_string();
        if name.is_empty() {
            continue;
        }
        if out.iter().any(|(n, _)| *n == name) {
            return Err(format!("{name} is in CARDS twice"));
        }
        let roles = roles.split([',', '/', '+', ')', ' ']).map(|r| r.trim_matches(WRAP).to_lowercase());
        let roles = roles.filter(|r| !r.is_empty() && r != "and");
        let roles = roles.map(|r| Role::parse(&r).ok_or(format!("\"{r}\" isn't a role; there are lead, worker, researcher and reviewer")));
        out.push((name, roles.collect::<Result<_, _>>()?));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setup_is_read_from_the_end_of_an_answer() {
        let answer = "I made a PROJECT for it, with claude in the lead.\n\n```\nADD bob: http://127.0.0.1:1234/v1 big/model\n\
                      **PROJECT shop:** ~/code/my shop\nCARDS: claude (lead, reviewer), bob (worker)\nSKILLS /coding, code-review\n\
                      FIRST Build the shop.\nThe texts are in ~/texts:\n- one\n```\n";
        let (said, lines) = split_setup(answer);
        assert_eq!(said, "I made a PROJECT for it, with claude in the lead.");
        let want = SetUp {
            add: vec![("bob".into(), "http://127.0.0.1:1234/v1 big/model".into())],
            project: "shop".into(),
            folder: Some("~/code/my shop".into()),
            cards: Some(vec![("claude".into(), vec![Role::Lead, Role::Reviewer]), ("bob".into(), vec![Role::Worker])]),
            skills: Some(vec!["coding".into(), "code-review".into()]),
            first: Some("Build the shop.\nThe texts are in ~/texts:\n- one".into()),
        };
        assert_eq!(SetUp::read(lines), Ok(want));
    }

    #[test]
    fn little_is_enough_and_talk_is_only_talk() {
        for talk in ["What do you want to make?", "PROJECT Shop of dreams\nis a nice name", "ADDED: nothing", ""] {
            assert_eq!(split_setup(talk), (talk, ""));
        }
        assert_eq!(split_setup("PROJECT shop"), ("", "PROJECT shop"));
        assert_eq!(split_setup("Done.\n**PROJECT shop**\nCARDS qwen").0, "Done.");
        assert_eq!(split_setup("```\nPROJECT shop\n```").0, "");
        assert_eq!(SetUp::read("PROJECT shop"), Ok(SetUp { project: "shop".into(), ..SetUp::default() }));
        assert_eq!(SetUp::read("PROJECT shop\nSKILLS none").unwrap().skills, Some(Vec::new()));
        assert_eq!(SetUp::read("PROJECT a\nCARDS qwen").unwrap().cards, Some(vec![("qwen".into(), Vec::new())]));
        assert!(SetUp::read("PROJECT a\nCARDS qwen (boss)").unwrap_err().contains("boss"));
        assert!(SetUp::read("PROJECT a\nPROJECT b").is_err());
        assert!(SetUp::read("PROJECT a\nCARDS qwen (lead), qwen (worker)").unwrap_err().contains("twice"));
        for none in ["none", "None.", "\"none\""] {
            assert_eq!(SetUp::read(&format!("PROJECT a\nFIRST {none}")).unwrap().first.as_deref(), Some(""), "{none}");
        }
    }

    #[test]
    fn marks_that_belong_to_the_text_stay() {
        let s = SetUp::read(
            "ADD qwen-: http://127.0.0.1:1234/v1 model*\n\
             **PROJECT app:** ~/code/c#\n\
             - CARDS `claude` (`lead`), qwen- (worker)\n\
             SKILLS c#, my-skill-, `/coding`\n\
             FIRST Port the app to C#",
        )
        .unwrap();
        assert_eq!(s.add, vec![("qwen-".into(), "http://127.0.0.1:1234/v1 model*".into())]);
        assert_eq!(s.project, "app");
        assert_eq!(s.folder.as_deref(), Some("~/code/c#"));
        assert_eq!(s.cards, Some(vec![("claude".into(), vec![Role::Lead]), ("qwen-".into(), vec![Role::Worker])]));
        assert_eq!(s.skills, Some(vec!["c#".into(), "my-skill-".into(), "coding".into()]));
        assert_eq!(s.first.as_deref(), Some("Port the app to C#"));

        let s = SetUp::read("`PROJECT notes: ~/notes-`\nFIRST Check `README.md`").unwrap();
        assert_eq!(s.project, "notes");
        assert_eq!(s.folder.as_deref(), Some("~/notes-"));
        assert_eq!(s.first.as_deref(), Some("Check `README.md`"));

        let s = SetUp::read("**PROJECT app: ~/notes-**\n**FIRST** Port the app to C#").unwrap();
        assert_eq!(s.project, "app");
        assert_eq!(s.folder.as_deref(), Some("~/notes-"));
        assert_eq!(s.first.as_deref(), Some("Port the app to C#"));

        let s = SetUp::read("PROJECT app\n* CARDS claude (lead)\nFIRST **bold** and *note*").unwrap();
        assert_eq!(s.cards, Some(vec![("claude".into(), vec![Role::Lead])]));
        assert_eq!(s.first.as_deref(), Some("**bold** and *note*"));
    }

    #[test]
    fn the_lines_are_found_however_a_model_writes_them() {
        for lines in [
            "1. PROJECT blog: ~/code/blog\n2. CARDS claude (lead), AND qwen (worker)\n3. FIRST Write.",
            "2) **PROJECT blog:** ~/code/blog\n• CARDS \"claude\" (lead), qwen (worker)\n**FIRST:** Write.",
            "PROJECT\tblog: \"~/code/blog\"\nCARDS\tclaude (lead), 'qwen' (worker)\nFIRST\tWrite.",
            "PROJECT \"blog\" ~/code/blog\nCARDS claude (lead), qwen (worker)\nFIRST Write.",
        ] {
            let answer = format!("I'd do this.\n\n{lines}");
            let (said, found) = split_setup(&answer);
            let s = SetUp::read(found).unwrap();
            assert_eq!((said, s.project.as_str(), s.folder.as_deref()), ("I'd do this.", "blog", Some("~/code/blog")), "{lines}");
            let team: Vec<_> = s.cards.unwrap().into_iter().map(|(name, _)| name).collect();
            assert_eq!((team, s.first.as_deref()), (vec!["claude".to_string(), "qwen".into()], Some("Write.")), "{lines}");
        }
        for talk in [
            "I'd suggest this:\nPROJECT PLAN\n\nIt fits.",
            "## PROJECT SETUP\nFirst, a name.",
            "PROJECT Overview",
            "1. PROJECT PLAN: start small\nOK?",
        ] {
            assert_eq!(split_setup(talk), (talk, ""));
        }
        assert_eq!(SetUp::read("ADD helper: codex\nPROJECT PLAN").unwrap().project, "");
        assert!(SetUp::read("PROJECT blog\nCARDS claude (lead),\nqwen (worker)").unwrap_err().contains("one line"));
    }

    #[test]
    fn code_blocks_inside_first_keep_their_closing_marks() {
        let inner = "FIRST Fix this:\n```rust\nfn f() {}\n```";
        assert_eq!(SetUp::read(&format!("PROJECT app\n{inner}")).unwrap().first.as_deref(), Some("Fix this:\n```rust\nfn f() {}\n```"));

        // An outer fence around the whole setup is still removed while the inner block stays intact.
        let answer = "Here.\n\n```text\nPROJECT app: ~/code/app\nFIRST Fix this:\n```rust\nfn f() {}\n```\n```\n";
        let (said, lines) = split_setup(answer);
        assert_eq!(said, "Here.");
        assert_eq!(SetUp::read(lines).unwrap().first.as_deref(), Some("Fix this:\n```rust\nfn f() {}\n```"));
    }

    #[test]
    fn crlf_bare_first_and_lowercase_prose() {
        let answer = "Here.\r\n\r\n```\r\nPROJECT app: ~/code/c#\r\nFIRST\r\nPort the app to C#\r\n```\r\n";
        let (said, lines) = split_setup(answer);
        assert_eq!(said, "Here.");
        let s = SetUp::read(lines).unwrap();
        assert_eq!(s.folder.as_deref(), Some("~/code/c#"));
        assert_eq!(s.first.as_deref(), Some("Port the app to C#"));

        // Lowercase words are left as prose so sentences like "Add notes: ..." don't trigger a setup.
        for talk in ["project shop: ~/code/shop", "add helper: codex", "Project demo: looks good"] {
            assert_eq!(split_setup(talk), (talk, ""));
        }
    }
}
