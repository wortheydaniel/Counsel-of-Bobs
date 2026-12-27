//! The agent for a model that's just a server: the model asks for a tool, it runs here in the sandbox, the output goes
//! back, until the model sends its report.
//!
//! It doesn't matter where the model runs. The tools always work on this computer, in this project.

use crate::tools::{Tools, list};
use crate::watch::Watch;
use crate::{CARE, End, Host, RULES, Turn, history};
use bobs_models::{Answer, Ask, Error, Message, Model, Piece, Role};
use bobs_proto::json::{Value, json};
use bobs_proto::{EndState, Stop, What};
use bobs_sandbox::Sandbox;
use std::collections::HashMap;
use std::thread;
use std::time::{Duration, Instant};

const NUDGE: &str =
    "(That reads like a plan, not a finished report. Do it now with tool calls. If it really is finished, send the report again.)";
const EMPTY: &str = "(Your last reply was empty. Carry on: start with a tool call, or answer.)";
/// How often in a row an answer may be cut off at the length limit.
const CUTS: u32 = 6;
const KEEPS_CUTTING: &str = "the model's answers keep hitting the length limit (max_tokens on the card, or its context)";
/// How often in a row an answer may be stopped because it only repeats itself.
const LOOPS: u32 = 2;
const REPEATING: &str = "(You were only repeating yourself, so that answer was stopped. Try something different, or say what's in the way. If \
     the same thing really is needed that often, have a command write it.)";
const TOO_LONG: &str = "(Your answer was cut off at the length limit. Carry on in smaller pieces, and write long text to files.)";
/// What a model that has no tools is told instead, where the others are told to use one.
const NO_TOOLS: &str = "(You have no tools here. Answer in words.)";
const EMPTY_TALK: &str = "(Your last reply was empty. Answer in words.)";
const REPEATING_TALK: &str =
    "(You were only repeating yourself, so that answer was stopped. Try something different, or say what's in the way.)";
const TOO_LONG_TALK: &str = "(Your answer was cut off at the length limit. Carry on in smaller pieces.)";
/// Everything that bobs says to the model by itself, so it isn't taken for something the owner said.
pub const OURS: [&str; 8] = [NUDGE, EMPTY, REPEATING, TOO_LONG, NO_TOOLS, EMPTY_TALK, REPEATING_TALK, TOO_LONG_TALK];

/// Without a limit, this much of the context stays free for an answer, or a quarter if that's less.
const ROOM: u64 = 32_000;

#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// Tokens the model has room for, unless its server says otherwise.
    pub context: u64,
    /// The longest single answer. Without a limit, answers that only repeat themselves are stopped.
    pub max_tokens: Option<u64>,
    pub vision: bool,
    pub command_time: Duration,
    pub run_time: Duration,
    /// After this long with one answer, the owner gets a note.
    pub long: Duration,
    pub max_moves: u32,
    /// How long to wait before asking a busy or broken server again.
    pub retry: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            context: 32_768,
            max_tokens: None,
            vision: false,
            command_time: Duration::from_secs(600),
            run_time: Duration::from_secs(120 * 60),
            long: Duration::from_secs(10 * 60),
            max_moves: 250,
            retry: Duration::from_secs(4),
        }
    }
}

pub struct NativeLoop<'a> {
    pub model: &'a dyn Model,
    pub sandbox: &'a Sandbox,
    pub settings: Settings,
}

impl NativeLoop<'_> {
    fn instructions(&self, turn: &Turn) -> String {
        if turn.talks {
            return turn.told();
        }
        format!(
            "{}\n\n{}\n\n{RULES}\n{CARE}\n\n\
             Work with your tools, and reply WITHOUT a tool call only when everything is done. Each command must finish within {} seconds. \
             Keep printed output short, because all of it stays in your context.",
            turn.about,
            self.sandbox.describe(),
            self.settings.command_time.as_secs(),
        )
    }

    /// Work on a turn until it's done. `conversation` is what [`Host::save`] last got, or empty.
    pub fn run(&self, turn: &Turn, mut conversation: Vec<Message>, host: &dyn Host, stop: &Stop) -> End {
        history::resume(&mut conversation, self.instructions(turn));
        conversation.push(Message::user(turn.ask.as_str()));
        host.save(&conversation);
        let end = self.work(&mut conversation, turn, host, stop);
        history::drop_images(&mut conversation);
        host.save(&conversation);
        end
    }

    fn work(&self, talk: &mut Vec<Message>, turn: &Turn, host: &dyn Host, stop: &Stop) -> End {
        let set = &self.settings;
        let tools = Tools { sandbox: self.sandbox, stop, vision: set.vision, time: set.command_time };
        let list = if turn.talks { json!([]) } else { list(set.vision, turn.changes) };
        let end = Instant::now() + set.run_time;
        // The tools' descriptions need room too.
        let tools_size = list.to_string().len() / 3;
        let mut context = set.context;
        let mut gauge = Gauge { known: history::size(talk), real: 1, guess: 1 };
        let mut halved = 0;
        let (mut empty, mut cut, mut loops, mut nudged, mut called) = (0, 0, 0, turn.talks, 0);
        // What it's told to do again, which is no use to a model that has no tools.
        let (say_empty, say_long, say_again) =
            if turn.talks { (EMPTY_TALK, TOO_LONG_TALK, REPEATING_TALK) } else { (EMPTY, TOO_LONG, REPEATING) };
        let mut repeats: HashMap<String, u32> = HashMap::new();
        for number in 1.. {
            for text in host.messages() {
                talk.push(Message::user(text));
            }
            host.save(talk);
            if stop.is_stopped() {
                return End::new(EndState::Stopped, "stopped");
            }
            if number > set.max_moves {
                return End::new(EndState::Error, format!("still not finished after {} moves", set.max_moves));
            }
            if Instant::now() >= end {
                return End::new(EndState::Error, format!("stopped at the time limit of {} minutes", set.run_time.as_secs() / 60));
            }
            // The owner can load the model with another context at any time, also while this runs. It matters, because LM Studio
            // doesn't refuse what's too long: it leaves out the middle without a word, and the model forgets what it did. Before
            // the first answer the model may not be loaded, and then the card counts.
            context = self.model.context().unwrap_or(context);
            let most = self.room(context).saturating_sub(tools_size);
            if gauge.tokens(history::size(talk)) > most {
                history::shrink(talk, gauge.size(most * 3 / 4)); // well below the line, so this happens rarely
                gauge.known = history::size(talk);
                if gauge.tokens(gauge.known) > most {
                    return End::new(EndState::Error, format!("this needs more context than the model has ({context} tokens)"));
                }
            }
            let guess = history::size(talk);
            let answer = match self.ask(talk, &list, end, host, stop) {
                Ok(Some(answer)) => answer,
                Ok(None) if Instant::now() >= end => continue, // the check above ends it
                Ok(None) => {
                    loops += 1;
                    if loops > LOOPS {
                        return End::new(EndState::Error, "the model keeps repeating itself");
                    }
                    host.event(What::Note { text: "It was only repeating itself, so that answer was stopped. It tries again.".into() });
                    talk.push(Message::user(say_again));
                    continue;
                }
                Err(Error::Stopped) => return End::new(EndState::Stopped, "stopped"),
                Err(Error::Refused(why)) if halved < 2 && says_too_long(&why) => {
                    halved += 1;
                    history::shrink(talk, guess / 2);
                    if history::size(talk) >= guess {
                        return End::new(EndState::Error, Error::Refused(why).to_string());
                    }
                    gauge.known = history::size(talk);
                    host.event(What::Note { text: "The conversation got too long for the model, so the oldest part was dropped.".into() });
                    continue;
                }
                Err(e) => return End::new(EndState::Error, e.to_string()),
            };
            gauge.learn(guess, (answer.prompt_tokens as usize).saturating_sub(tools_size));
            history::drop_images(talk);
            let text = visible(&answer.text);
            if answer.calls.is_empty() {
                if text.is_empty() {
                    empty += 1;
                    if empty > 4 {
                        return End::new(EndState::Error, "the model keeps sending empty answers");
                    }
                    talk.push(Message::user(if answer.cut { say_long } else { say_empty }));
                    continue;
                }
                talk.push(Message::assistant(answer.text.as_str(), Vec::new()));
                if answer.cut {
                    cut += 1;
                    if cut > CUTS {
                        return End::new(EndState::Error, KEEPS_CUTTING);
                    }
                    talk.push(Message::user(say_long));
                    continue;
                }
                (cut, loops) = (0, 0);
                let end = End::answer(text.as_str());
                if end.state == EndState::Blocked {
                    return end;
                }
                if text.ends_with(':') && !nudged {
                    nudged = true;
                    talk.push(Message::user(NUDGE));
                    continue;
                }
                let more = host.messages(); // the last chance for something that came in during this answer
                if more.is_empty() {
                    return end;
                }
                talk.extend(more.into_iter().map(Message::user));
                continue;
            }
            empty = 0;
            if turn.talks {
                // It has no tools, so nothing it asks for may run.
                called += 1;
                if called > LOOPS {
                    return End::new(EndState::Error, "the model keeps trying to use tools, and it has none");
                }
                talk.push(Message::user(NO_TOOLS));
                continue;
            }
            talk.push(Message::assistant(answer.text, history::whole(answer.calls.clone())));
            host.save(talk); // before anything runs, so a restart knows what was going on
            let mut images = Vec::new();
            for (i, call) in answer.calls.iter().enumerate() {
                if stop.is_stopped() {
                    return End::new(EndState::Stopped, "stopped"); // calls without an output are filled in when it goes on
                }
                let mut done = tools.call(&format!("{number}.{}", i + 1), call, &|what| host.event(what));
                let times = repeats.entry(format!("{} {}", call.function.name, call.function.arguments)).or_default();
                *times += 1;
                if *times >= 4 {
                    done.text +=
                        &format!("\n[You've done exactly this {times} times. Try something different, or finish with what you have.]");
                }
                talk.push(Message::tool(&call.id, done.text));
                images.extend(done.image);
            }
            (cut, loops) = if answer.cut { (cut + 1, loops) } else { (0, 0) };
            if cut > CUTS {
                return End::new(EndState::Error, KEEPS_CUTTING);
            }
            // After all the outputs, because servers want those right behind the calls.
            if answer.cut {
                talk.push(Message::user(TOO_LONG));
            }
            talk.extend(images.iter().map(|data| Message::image("The image you asked for:", data)));
        }
        unreachable!("the limit on moves ends the loop")
    }

    /// How much of the context is left for the conversation when there's room for an answer too.
    fn room(&self, context: u64) -> usize {
        // The limit on the card fits the context on the card. The server may have loaded the model with less.
        let answer = self.settings.max_tokens.map_or((context / 4).min(ROOM), |most| most.min(context / 2));
        context.saturating_sub(answer) as usize
    }

    /// One answer. It's None if it was stopped on the way, because it only repeated itself or the time was up.
    fn ask(&self, messages: &[Message], tools: &Value, end: Instant, host: &dyn Host, stop: &Stop) -> Result<Option<Answer>, Error> {
        debug_assert_eq!(messages[0].role, Role::System);
        let ask = Ask { messages, tools, max_tokens: self.settings.max_tokens };
        // Stops only this answer. The owner's stop does that too.
        let enough = Stop::new();
        let too = enough.clone();
        let _link = stop.on_stop(move || too.stop());
        let answer = thread::scope(|scope| {
            let _done = StopWhenDone(&enough); // the clock too, or this would wait for it
            scope.spawn(|| self.clock(end, host, &enough));
            self.tries(&ask, host, &enough)
        });
        match answer {
            Err(Error::Stopped) if !stop.is_stopped() => Ok(None),
            answer => answer.map(Some),
        }
    }

    /// Tells the owner when an answer takes long, and stops it when the time is up. It has a thread of its own, because a server
    /// can be silent all that time.
    fn clock(&self, end: Instant, host: &dyn Host, enough: &Stop) {
        let left = |until: Instant| until.saturating_duration_since(Instant::now());
        let long = Instant::now() + self.settings.long;
        if long < end {
            if enough.wait(left(long)) {
                return;
            }
            let minutes = self.settings.long.as_secs() / 60;
            let text = format!("It's been on this one answer for {minutes} minutes. Stop it if that looks wrong.");
            host.event(What::Note { text });
        }
        if !enough.wait(left(end)) {
            enough.stop();
        }
    }

    /// Asks again a few times when the server is busy or the answer broke off.
    fn tries(&self, ask: &Ask, host: &dyn Host, enough: &Stop) -> Result<Answer, Error> {
        let mut tries = 0;
        loop {
            let (start, mut watch) = (Instant::now(), Watch::default());
            let answer = self.model.answer(ask, enough, &mut |piece| {
                if enough.is_stopped() {
                    return; // it was still on its way
                }
                match piece {
                    Piece::Text(text) => host.event(What::Text { text: text.into() }),
                    Piece::Thinking(text) => host.event(What::Thinking { text: text.into() }),
                    Piece::Call(_) => {} // shown once it's whole
                }
                if ask.max_tokens.is_none() && watch.add(piece) {
                    enough.stop();
                }
            });
            if enough.is_stopped() {
                return Err(Error::Stopped);
            }
            tries += 1;
            match answer {
                Ok(answer) => {
                    let millis = start.elapsed().as_millis() as u64;
                    host.event(What::Usage { prompt: answer.prompt_tokens, completion: answer.completion_tokens, millis });
                    return Ok(answer);
                }
                Err(e @ (Error::Busy(_) | Error::Off(_) | Error::CutOff(_))) if tries < 3 => {
                    host.event(What::Note { text: format!("{e}. Asking again.") });
                    if enough.wait(self.settings.retry) {
                        return Err(Error::Stopped);
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }
}

/// Stops something at the end of a block, also when that ends with a panic.
struct StopWhenDone<'a>(&'a Stop);

impl Drop for StopWhenDone<'_> {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// Turns our guesses of a conversation's size into tokens. They're too low for text like long numbers, so this learns
/// from the count the server sends with every answer.
struct Gauge {
    /// The size, as we guess it, that `real` and `guess` are about.
    known: usize,
    real: usize,
    guess: usize,
}

impl Gauge {
    fn learn(&mut self, guess: usize, real: usize) {
        self.known = guess;
        (self.real, self.guess) = if real > guess { (real, guess.max(1)) } else { (1, 1) };
    }

    /// What was added since the last count is taken at its worst, one token for every byte.
    fn tokens(&self, size: usize) -> usize {
        size.min(self.known) * self.real / self.guess + size.saturating_sub(self.known) * 3
    }

    fn size(&self, tokens: usize) -> usize {
        tokens * self.guess / self.real
    }
}

fn says_too_long(why: &str) -> bool {
    let why = why.to_lowercase();
    why.contains("context") || why.contains("too long") || why.contains("maximum") && why.contains("token")
}

/// The answer without thinking that some models put in the text itself.
fn visible(text: &str) -> String {
    text.rsplit_once("</think>").map_or(text, |(_, after)| after).trim().to_string()
}
