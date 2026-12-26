//! Reads one streamed answer: lines starting with `data: `, ending with `data: [DONE]`.

use crate::{Answer, Error, Piece, ToolCall};
use bobs_http::read_line;
use bobs_proto::json::{self, Value};
use std::cell::Cell;
use std::io::BufRead;

const MAX_LINE: usize = 4 << 20;
/// Text, thinking and calls together. No model gets there by working.
const MAX_ANSWER: usize = 16 << 20;
const MAX_CALLS: u64 = 64;

/// It's only a whole answer if the server said that it's done.
pub fn read(from: &mut impl BufRead, piece: &mut dyn FnMut(Piece)) -> Result<Answer, Error> {
    let mut answer = Answer::default();
    let (size, mut finished) = (Cell::new(0), false);
    let piece = &mut |p: Piece| {
        let (Piece::Text(text) | Piece::Thinking(text) | Piece::Call(text)) = p;
        size.set(size.get() + text.len());
        piece(p);
    };
    loop {
        let line = read_line(from, MAX_LINE).map_err(|e| Error::CutOff(e.to_string()))?;
        let Some(line) = line else {
            return Err(Error::CutOff("the stream ended without saying it was done".into()));
        };
        let Some(data) = line.strip_prefix(b"data:").map(<[u8]>::trim_ascii) else {
            continue; // comments, blank lines and other fields
        };
        if data == b"[DONE]" {
            // A server that crashed in the middle can still close its stream politely.
            return if finished { tidy(answer) } else { Err(Error::CutOff("the model stopped in the middle".into())) };
        }
        let chunk: Value = json::from_slice(data).map_err(|_| Error::CutOff("part of the answer wasn't valid JSON".into()))?;
        if let Some(error) = chunk.get("error").filter(|e| !e.is_null()) {
            return Err(Error::CutOff(message(error)));
        }
        if let Some(usage) = chunk.get("usage").filter(|u| u.is_object()) {
            answer.prompt_tokens = usage["prompt_tokens"].as_u64().unwrap_or(answer.prompt_tokens);
            answer.completion_tokens = usage["completion_tokens"].as_u64().unwrap_or(answer.completion_tokens);
        }
        let choice = &chunk["choices"][0];
        add(&mut answer, &choice["delta"], piece)?;
        if let Some(why) = choice["finish_reason"].as_str() {
            finished = true;
            answer.cut = why == "length";
        }
        if size.get() > MAX_ANSWER {
            return Err(Error::TooLong);
        }
    }
}

fn add(answer: &mut Answer, delta: &Value, piece: &mut dyn FnMut(Piece)) -> Result<(), Error> {
    let text = |name: &str| delta[name].as_str().filter(|t| !t.is_empty());
    if let Some(t) = text("reasoning").or_else(|| text("reasoning_content")) {
        piece(Piece::Thinking(t));
    }
    if let Some(t) = text("content") {
        answer.text.push_str(t);
        piece(Piece::Text(t));
    }
    for part in delta["tool_calls"].as_array().into_iter().flatten() {
        let index = part["index"].as_u64().unwrap_or(0);
        if index >= MAX_CALLS {
            return Err(Error::Refused("the model asked for too many tools at once".into()));
        }
        let index = index as usize;
        if answer.calls.len() <= index {
            answer.calls.resize_with(index + 1, ToolCall::default);
        }
        let call = &mut answer.calls[index];
        if let Some(id) = part["id"].as_str().filter(|_| call.id.is_empty()) {
            call.id = id.to_string();
        }
        if let Some(name) = part["function"]["name"].as_str().filter(|_| call.function.name.is_empty()) {
            call.function.name = name.to_string();
        }
        if let Some(arguments) = part["function"]["arguments"].as_str() {
            call.function.arguments.push_str(arguments);
            piece(Piece::Call(arguments));
        }
    }
    Ok(())
}

/// Drop gaps in the list of calls, and give every call what the format needs.
fn tidy(mut answer: Answer) -> Result<Answer, Error> {
    answer.calls.retain(|c| !c.function.name.is_empty());
    for (i, call) in answer.calls.iter_mut().enumerate() {
        call.kind = "function".into();
        if call.id.is_empty() {
            call.id = format!("call_{i}");
        }
    }
    Ok(answer)
}

/// The message in an error, whichever way the server wraps it.
pub fn message(error: &Value) -> String {
    let inner = error.get("error").unwrap_or(error);
    let text = inner.as_str().or_else(|| inner["message"].as_str()).map_or_else(|| inner.to_string(), str::to_string);
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(stream: &str) -> (Result<Answer, Error>, String, String, String) {
        let (mut text, mut thinking, mut calls) = (String::new(), String::new(), String::new());
        let answer = read(&mut stream.as_bytes(), &mut |p| match p {
            Piece::Text(t) => text += t,
            Piece::Thinking(t) => thinking += t,
            Piece::Call(t) => calls += t,
        });
        (answer, text, thinking, calls)
    }

    /// Lines as vLLM 0.35 sends them for qwen.
    const VLLM: &str = r#"data: {"choices":[{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":null}]}

data: {"choices":[{"index":0,"delta":{"reasoning":"I should"},"finish_reason":null}]}

data: {"choices":[{"index":0,"delta":{"content":"Listing."},"finish_reason":null}]}

data: {"choices":[{"index":0,"delta":{"tool_calls":[{"id":"t1","type":"function","index":0,"function":{"name":"run_shell"}}]},"finish_reason":null}]}

data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"command\": \"ls"}}]},"finish_reason":null}]}

data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":" -la\"}"}}]},"finish_reason":null}]}

data: {"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}

data: {"choices":[],"usage":{"prompt_tokens":277,"completion_tokens":75}}

data: [DONE]
"#;

    #[test]
    fn a_vllm_answer_with_a_tool_call() {
        let (answer, text, thinking, calls) = run(VLLM);
        let answer = answer.unwrap();
        assert_eq!((text.as_str(), thinking.as_str(), answer.text.as_str()), ("Listing.", "I should", "Listing."));
        assert_eq!((answer.prompt_tokens, answer.completion_tokens, answer.cut), (277, 75, false));
        assert_eq!(answer.calls.len(), 1);
        assert_eq!((answer.calls[0].id.as_str(), answer.calls[0].function.arguments.as_str()), ("t1", r#"{"command": "ls -la"}"#));
        assert_eq!(calls, r#"{"command": "ls -la"}"#, "it can be watched while it's written");
    }

    #[test]
    fn a_broken_stream_is_never_a_whole_answer() {
        let done = VLLM.find("data: [DONE]").unwrap();
        for cut in 0..done {
            assert!(matches!(run(&VLLM[..cut]).0, Err(Error::CutOff(_))), "cut at {cut}");
        }
        for bad in [
            "data: [DONE]\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\ndata: [DONE]\n",
            "data: {\"error\":{\"message\":\"out of memory\"}}\n",
            "data: {nope\n",
        ] {
            assert!(matches!(run(bad).0, Err(Error::CutOff(_))), "{bad}");
        }
    }

    #[test]
    fn odd_answers_are_survived() {
        let end = "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\ndata: [DONE]\n";
        let one = |delta: &str| run(&format!(": wait\n\ndata: {{\"choices\":[{{\"delta\":{delta}}}]}}\n{end}")).0;
        assert!(one("{}").unwrap().cut);
        assert!(one("null").is_ok());
        assert!(one(r#"{"content":5,"tool_calls":"x"}"#).is_ok());
        let gap = one(r#"{"tool_calls":[{"index":2,"function":{"name":"a","arguments":"{}"}}]}"#).unwrap();
        assert_eq!((gap.calls.len(), gap.calls[0].id.as_str(), gap.calls[0].kind.as_str()), (1, "call_0", "function"));
        assert!(matches!(one(r#"{"tool_calls":[{"index":999999999}]}"#), Err(Error::Refused(_))));
    }

    #[test]
    fn an_answer_has_an_end_and_thinking_counts_too() {
        let much = "x".repeat(1 << 20);
        let call = json::json!({"tool_calls": [{"index": 0, "function": {"name": "f", "arguments": much}}]});
        for delta in [json::json!({"content": much}), json::json!({"reasoning": much}), call] {
            let line = format!("data: {}\n\n", json::json!({"choices": [{"delta": delta}]}));
            assert_eq!(run(&line.repeat(17)).0, Err(Error::TooLong));
        }
        // What's around a small piece doesn't count, because then a long answer in small pieces would end here.
        let around = format!("data: {}\n\n", json::json!({"choices": [{"delta": {"content": "x"}}], "around": much}));
        assert_eq!(
            run(&(around.repeat(130) + "data: {\"choices\":[{\"finish_reason\":\"stop\"}]}\ndata: [DONE]\n")).0.unwrap().text.len(),
            130
        );
    }
}
