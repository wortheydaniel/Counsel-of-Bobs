//! Keeping a conversation valid, and small enough for the model.

use crate::native::OURS;
use crate::tools::arguments;
use bobs_models::{Content, Message, Role, ToolCall};
use bobs_proto::json::Value;

pub const SEEN: &str = "[an image you looked at earlier; call view_image again if you need it]";
const CUT: &str = "[older output removed to save room; run the command again if you need it]";
/// So many of the latest messages keep their outputs.
const LATEST: usize = 6;
const START: &str = "[the start was removed to save room]\n";
const LEFT_OUT: &str = "[left out here to save room]";
/// How much is left of a long answer.
const KEPT: usize = 3_000;
/// What's longer than this in a call is left out.
const LONG: usize = 1_000;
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

/// Make room: first drop the oldest tool outputs, then the oldest turns. If the last turn alone is too much, shorten what the
/// model wrote in it, and then drop its oldest steps. The instructions, the last thing the owner said and the latest few
/// messages stay.
pub fn shrink(messages: &mut Vec<Message>, room: usize) {
    let recent = messages.len().saturating_sub(LATEST);
    for i in 1..recent {
        if size(messages) <= room {
            return;
        }
        if messages[i].role == Role::Tool && messages[i].text().len() > 300 {
            messages[i].content = Content::Text(CUT.into());
        }
    }
    // Cutting only where a turn or a step starts never leaves an output without its call.
    while size(messages) > room {
        let Some(next) = (2..messages.len()).find(|i| starts_turn(&messages[*i])) else { break };
        messages.drain(1..next);
    }
    for i in 1..messages.len() {
        if size(messages) <= room {
            return;
        }
        shorten(&mut messages[i]);
    }
    while size(messages) > room {
        let steps = 3..messages.len().saturating_sub(LATEST - 1);
        let Some(next) = steps.into_iter().find(|i| messages[*i].role == Role::Assistant) else { return };
        messages.drain(2..next);
    }
}

/// Whether the owner said this. What bobs says in between and images have the same role, because servers know no other.
fn starts_turn(message: &Message) -> bool {
    let text = message.text();
    message.role == Role::User && matches!(message.content, Content::Text(_)) && text != SEEN && !OURS.contains(&text)
}

/// Keep the end of a long answer, so the model can carry on from there, and of a call what it was about.
fn shorten(message: &mut Message) {
    if message.role != Role::Assistant {
        return;
    }
    let text = message.text();
    if text.len() > KEPT + START.len() {
        message.content = Content::Text(START.to_string() + &text[text.ceil_char_boundary(text.len() - KEPT)..]);
    }
    for call in message.tool_calls.iter_mut().filter(|c| c.function.arguments.len() > LONG) {
        let Some(Value::Object(mut given)) = arguments(call) else { continue };
        for value in given.values_mut().filter(|v| v.as_str().is_some_and(|t| t.len() > LONG)) {
            *value = LEFT_OUT.into();
        }
        call.function.arguments = Value::Object(given).to_string();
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
    use bobs_proto::json;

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
    fn one_long_turn_gets_shorter_too() {
        let mut long = vec![Message::system("rules"), Message::user("before"), Message::assistant("ok", vec![]), Message::user("the task")];
        for i in 0..60 {
            let mut call = call(&i.to_string());
            call.function.arguments = json::json!({"path": format!("{i}.txt"), "content": "ä".repeat(2000)}).to_string();
            long.extend([Message::assistant("€".repeat(2000), vec![call]), Message::tool(&i.to_string(), "[wrote it]")]);
            long.extend((i % 7 == 0).then(|| Message::user(OURS[i % OURS.len()])));
        }
        for room in [200_000, 90_000, 30_000, 8_000, 5_000] {
            let mut m = long.clone();
            shrink(&mut m, room);
            assert!(size(&m) <= room && valid(&m), "{room}: {}", size(&m));
            assert!(m.iter().flat_map(|m| &m.tool_calls).all(|c| arguments(c).is_some()), "{room}");
            assert!(room > 90_000 || m[1].text() == "the task", "{room}: {}", m[1].text());
            assert_eq!(m[m.len() - 1], long[long.len() - 1], "{room}");
        }
        // Many calls at once that aren't so long.
        let calls = (0..12).map(|i| {
            let arguments = json::json!({"path": format!("{i}.txt"), "content": "x".repeat(2_800)}).to_string();
            ToolCall { function: Function { arguments, ..call("").function }, ..call(&i.to_string()) }
        });
        let mut m = vec![Message::system("rules"), Message::user("the task"), Message::assistant("", calls.collect())];
        shrink(&mut m, 4_000);
        assert!(size(&m) <= 4_000 && m[2].tool_calls[11].function.arguments.contains("11.txt"), "{}", size(&m));
        // An answer that was cut off can go on from its end.
        let mut m = vec![Message::system("rules"), Message::user("the task"), Message::assistant("€".repeat(50_000) + "end", vec![])];
        shrink(&mut m, 2_000);
        assert!(m[2].text().starts_with(START) && m[2].text().ends_with("€end") && m[2].text().len() > KEPT, "{}", m[2].text().len());
        let once = m.clone();
        shrink(&mut m, 0);
        assert_eq!(m, once);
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
