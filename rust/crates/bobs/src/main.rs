//! The `bobs` program: command line, daemon wiring and `doctor`.

mod about;
mod client;
mod commands;
mod daemon;
mod doctor;
mod import;
mod jobs;
mod key;
mod service;
mod show;
mod skills;

use std::process::ExitCode;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match commands::run(&arguments) {
        Ok(code) => code,
        Err(why) => {
            eprintln!("bobs: {}", bobs_proto::printable(&why));
            ExitCode::FAILURE
        }
    }
}
