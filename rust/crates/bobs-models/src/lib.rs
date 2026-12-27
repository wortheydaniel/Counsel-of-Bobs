//! Streams answers from OpenAI-style model servers, local or a peer's.

mod message;
mod server;
mod sse;

pub use message::{Content, Function, Message, Role, ToolCall};
pub use server::{OpenAiServer, refusal};
pub use sse::read as read_answer;

use bobs_proto::{Stop, json};
use std::fmt;

/// Something that answers a conversation. Agents only know this, so it doesn't matter to them where the model runs.
pub trait Model: Send + Sync {
    /// How many tokens the model has room for right now, if its server can be asked. It can change while the program runs.
    fn context(&self) -> Option<u64> {
        None
    }

    fn answer(&self, ask: &Ask, stop: &Stop, piece: &mut dyn FnMut(Piece)) -> Result<Answer, Error>;
}

pub struct Ask<'a> {
    pub messages: &'a [Message],
    /// Tools the model may call, in the OpenAI format.
    pub tools: &'a json::Value,
    /// The longest answer it may give. Without this, the server decides.
    pub max_tokens: Option<u64>,
}

/// Part of an answer, as it arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Piece<'a> {
    Text(&'a str),
    Thinking(&'a str),
    /// Part of what it gives a tool.
    Call(&'a str),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    pub text: String,
    pub calls: Vec<ToolCall>,
    /// It hit the length limit.
    pub cut: bool,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Stopped,
    /// The server isn't answering.
    Off(String),
    /// It's there, but someone else is using it.
    Busy(String),
    /// Out of usage or credits.
    Quota(String),
    /// The answer broke off. What came before must not be taken for a whole answer.
    CutOff(String),
    /// It went on for longer than anyone could want.
    TooLong,
    Refused(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Stopped => write!(f, "stopped"),
            Error::Off(why) => write!(f, "the model server isn't answering: {why}"),
            Error::Busy(why) => write!(f, "the model is busy: {why}"),
            Error::Quota(why) => write!(f, "out of usage: {why}"),
            Error::CutOff(why) => write!(f, "the answer was cut off: {why}"),
            Error::TooLong => write!(f, "the answer got far too long"),
            Error::Refused(why) => write!(f, "the model server refused: {why}"),
        }
    }
}

impl std::error::Error for Error {}
