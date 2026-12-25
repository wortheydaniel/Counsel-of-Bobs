//! Everything the daemon knows and does, without how clients reach it: projects, cards, runs, jobs and who is watching.

mod board;
mod discover;
mod guide;
mod hand;
mod jobs;
mod notes;
mod place;
mod plan;
mod prompt;
mod signal;
mod work;

pub use board::{Board, Sent, can_be_project};
pub use discover::{PORTS, discover};
pub use place::Watching;
pub use signal::Signal;
