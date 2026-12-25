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
    /// The first message to the lead.
    pub first: String,
}

/// What models put around such a line.
const MARKS: [char; 7] = [' ', '*', '-', '`', '#', '>', '\t'];

/// The word that a line starts with, and the rest of it.
fn word(line: &str) -> Option<(&'static str, &str)> {
    let line = line.trim().trim_matches(MARKS);
    ["ADD", "PROJECT", "CARDS", "SKILLS", "FIRST"].into_iter().find_map(|w| {
        let rest = line.strip_prefix(w)?;
        rest.starts_with([' ', ':', '*']).then(|| (w, rest.trim_start_matches([':', '*', ' '])))
    })
}

/// `name: rest`
fn named(text: &str) -> (String, &str) {
    let (name, rest) = text.split_once(':').unwrap_or((text, ""));
    (name.trim_matches(MARKS).to_lowercase(), rest.trim_matches(MARKS))
}

/// Split an answer into what's for the owner, and the lines about what to set up.
pub fn split_setup(answer: &str) -> (&str, &str) {
    let mut at = 0;
    for line in answer.split_inclusive('\n') {
        if word(line).is_some_and(|(w, rest)| matches!(w, "ADD" | "PROJECT") && valid_name(&named(rest).0)) {
            let (said, lines) = answer.split_at(at);
            let said = said.trim_end();
            // Some models put the lines in a code block.
            let said = said.rsplit_once('\n').filter(|(_, last)| last.starts_with("```")).map_or(said, |(before, _)| before);
            return (if said.starts_with("```") && !said.contains('\n') { "" } else { said.trim_end() }, lines);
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
            let Some((what, rest)) = word(line) else { continue };
            match what {
                "ADD" => {
                    let (name, on) = named(rest);
                    s.add.push((name, on.into()));
                }
                "PROJECT" if !s.project.is_empty() => return Err("only one project at a time".into()),
                "PROJECT" => {
                    let (name, folder) = named(rest);
                    s.project = name;
                    s.folder = Some(folder.to_string()).filter(|f| !f.is_empty());
                }
                "CARDS" => s.cards = Some(cards(rest)?),
                "SKILLS" => {
                    let names = rest.split(',').map(|n| n.trim_matches(MARKS).trim_start_matches('/').to_lowercase());
                    s.skills = Some(names.filter(|n| !n.is_empty() && n != "none").collect());
                }
                // Everything that's left is the message.
                _ => {
                    let more: Vec<_> = [rest].into_iter().chain(all.by_ref()).collect();
                    let text = more.join("\n");
                    s.first = text.trim().trim_end_matches("```").trim().into();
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
        let name = name.trim_matches(MARKS).to_lowercase();
        if name.is_empty() {
            continue;
        }
        let roles = roles.split([',', '/', '+', ')', ' ']).map(|r| r.trim_matches(MARKS).to_lowercase());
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
            first: "Build the shop.\nThe texts are in ~/texts:\n- one".into(),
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
    }
}
