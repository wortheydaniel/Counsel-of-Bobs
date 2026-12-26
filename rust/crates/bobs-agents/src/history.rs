//! Keeping a conversation valid, and small enough for the model.

use crate::tools::arguments;
use bobs_models::{Content, Message, Role, ToolCall};

pub const SEEN: &str = "[an image you looked at earlier; call view_image again if you need it]";
const CUT: &str = "[older output removed to save room; run the command again if you need it]";
const INTERRUPTED: &str = "[interrupted before it finished; check what happened and run it again if it's still needed]";

/// A rough token count, on the high side.
pub fn size(messages: &[Message]) -> usize {
    messages
        .iter()
        .map(|m| {
            let content = match &m.content {
                Content::Text(text) => text.len() / 3,
                Content::Parts(parts) => parts.iter().map(|p| p["text"].as_str().map_or(1500, |t| t.len() / 3)).sum(),
            };
            let calls: usize = m.tool_calls.iter().map(|c| (c.function.arguments.len() + c.function.name.len()) / 3 + 20).sum();
            content + calls + 8
        })
        .sum()
}

/// Make room: first drop the oldest tool outputs, then the oldest turns. The instructions, the last thing the owner said
/// and the latest few messages stay.
pub fn shrink(messages: &mut Vec<Message>, room: usize) {
    let recent = messages.len().saturating_sub(6);
    for i in 1..recent {
        if size(messages) <= room {
            return;
        }
        if messages[i].role == Role::Tool && messages[i].text().len() > 300 {
            messages[i].content = Content::Text(CUT.into());
        }
    }
    while size(messages) > room {
        // A turn starts with something from the owner. Cutting only there never leaves an output without its call.
        let Some(next) = (2..messages.len()).find(|i| messages[*i].role == Role::User) else { return };
        messages.drain(1..next);
    }
}

/// Calls as they can stay in a conversation. Some servers refuse every message of one that has broken arguments in it.
pub fn whole(mut calls: Vec<ToolCall>) -> Vec<ToolCall> {
    for call in calls.iter_mut().filter(|c| arguments(c).is_none()) {
        call.function.arguments = "{}".into();
    }
    calls
}

/// Get a saved conversation ready to go on: new instructions, no old images, no broken calls, and an output for every call.
pub fn resume(messages: &mut Vec<Message>, system: String) {
    messages.retain(|m| m.role != Role::System);
    messages.insert(0, Message::system(system));
    drop_images(messages);
    for m in messages.iter_mut() {
        m.tool_calls = whole(std::mem::take(&mut m.tool_calls));
    }
    let Some(last) = messages.iter().rposition(|m| m.role == Role::Assistant) else { return };
    let answered: Vec<_> = messages[last..].iter().filter_map(|m| m.tool_call_id.clone()).collect();
    let missing: Vec<_> =
        messages[last].tool_calls.iter().filter(|c| !answered.contains(&c.id)).map(|c| Message::tool(&c.id, INTERRUPTED)).collect();
    let after = last + 1 + answered.len();
    messages.splice(after..after, missing);
}

/// Images take a lot of room, so the model sees each one once.
pub fn drop_images(messages: &mut [Message]) {
    for m in messages.iter_mut().filter(|m| matches!(m.content, Content::Parts(_))) {
        m.content = Content::Text(SEEN.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bobs_models::Function;

    fn call(id: &str) -> ToolCall {
        ToolCall { id: id.into(), kind: "function".into(), function: Function { name: "run_shell".into(), arguments: "{}".into() } }
    }

    /// Every call has its output right behind it, and nothing else has one.
    fn valid(messages: &[Message]) -> bool {
        let mut open: Vec<&str> = Vec::new();
        for m in messages {
            match &m.tool_call_id {
                Some(id) => match open.iter().position(|o| o == id) {
                    Some(at) => drop(open.remove(at)),
                    None => return false,
                },
                None if !open.is_empty() => return false,
                None => open = m.tool_calls.iter().map(|c| c.id.as_str()).collect(),
            }
        }
        open.is_empty()
    }

    fn long() -> Vec<Message> {
        let mut m = vec![Message::system("rules")];
        for turn in 0..10 {
            m.push(Message::user(format!("ask {turn}")));
            for i in 0..5 {
                m.push(Message::assistant("", vec![call(&format!("{turn}-{i}"))]));
                m.push(Message::tool(&format!("{turn}-{i}"), "x".repeat(3000)));
            }
            m.push(Message::assistant("y".repeat(600), vec![]));
        }
        m
    }

    #[test]
    fn shrinking_keeps_it_valid_and_keeps_what_matters() {
        for room in [100_000, 20_000, 5_000, 1_500] {
            let mut m = long();
            shrink(&mut m, room);
            assert!(size(&m) <= room.max(4000), "{room}: {}", size(&m));
            assert!(valid(&m), "{room}");
            assert_eq!(m[0].text(), "rules");
            assert!(m.iter().any(|m| m.text() == "ask 9"), "{room}: the last question must stay");
        }
        let mut m = long();
        shrink(&mut m, 100_000);
        assert_eq!(m, long(), "nothing to do");
    }

    #[test]
    fn interrupted_calls_get_an_output() {
        let mut m = vec![
            Message::system("old"),
            Message::user("ask"),
            Message::image("look", "data:"),
            Message::assistant("", vec![call("a"), call("b")]),
            Message::tool("a", "done"),
        ];
        resume(&mut m, "new".into());
        assert!(valid(&m));
        assert_eq!((m[0].text(), m[2].text(), m[5].text()), ("new", SEEN, INTERRUPTED));
        let before = m.clone();
        resume(&mut m, "new".into());
        assert_eq!(m, before);
    }
}
