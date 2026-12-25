//! The background program that owns all state. Clients reach it over a Unix socket in a folder only the owner can open.

use bobs_engine::{Board, Sent, Watching};
use bobs_http::read_line;
use bobs_proto::{GUIDE, PROTOCOL, Reply, Request, json};
use bobs_store::{Paths, listen, make_dir};
use std::fs::{self, File, Permissions};
use std::io::{self, BufReader, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::thread;
use std::time::{Duration, Instant};

const MAX_REQUEST: usize = 8 << 20;
const QUIET: Duration = Duration::from_secs(15);
const LEAVING: Duration = Duration::from_secs(2);
const CHECK_SERVERS: Duration = Duration::from_secs(30);

/// Tells one build of this program from another.
pub fn build() -> String {
    // The path says "(deleted)" once a new build has replaced the file, so go through the running program itself.
    fs::metadata("/proc/self/exe").map_or_else(|_| "?".into(), |m| format!("{}-{}-{}", m.ino(), m.mtime(), m.size()))
}

pub fn run(paths: &Paths) -> Result<(), String> {
    let start = || -> io::Result<(File, UnixListener, Arc<Board>)> {
        make_dir(&paths.run)?;
        fs::set_permissions(&paths.run, Permissions::from_mode(0o700))?;
        let lock = File::create(paths.lock())?;
        // The one before may have said goodbye but not be gone yet.
        let end = Instant::now() + LEAVING;
        while lock.try_lock().is_err() {
            if Instant::now() > end {
                return Err(io::Error::other("it's already running"));
            }
            thread::sleep(Duration::from_millis(10));
        }
        let board = Arc::new(Board::open(paths.clone())?);
        // We hold the lock, so a socket that's still there is left from a crash.
        let _ = fs::remove_file(paths.socket());
        Ok((lock, listen(&paths.socket())?, board))
    };
    let (_lock, listener, board) = start().map_err(|e| format!("the daemon can't start: {e}"))?;
    let checking = board.clone();
    thread::spawn(move || {
        loop {
            checking.check_servers();
            if let Err(e) = checking.check_skills() {
                eprintln!("couldn't look at the shared skills: {e}");
            }
            thread::sleep(CHECK_SERVERS);
        }
    });
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            thread::sleep(Duration::from_millis(50)); // such as too many open files
            continue;
        };
        let (board, socket) = (board.clone(), paths.socket());
        let _ = thread::Builder::new().name("client".into()).spawn(move || {
            if serve(&board, &stream).unwrap_or(false) {
                board.close();
                let _ = fs::remove_file(socket);
                let _ = send(&stream, &Reply::Ok);
                std::process::exit(0);
            }
        });
    }
    Ok(())
}

fn send(mut to: &UnixStream, reply: &Reply) -> io::Result<()> {
    let mut line = json::to_vec(reply)?;
    line.push(b'\n');
    to.write_all(&line)
}

/// Answer one request. True if it was to shut down. An error means the client has gone, which stops nothing.
fn serve(board: &Arc<Board>, stream: &UnixStream) -> io::Result<bool> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let request = match read_line(&mut BufReader::new(stream), MAX_REQUEST) {
        Ok(Some(line)) => json::from_slice(&line).map_err(|e| format!("bobs didn't understand that request: {e}")),
        Ok(None) => return Ok(false),
        Err(e) => Err(e.to_string()),
    };
    let ok = |done: Result<(), String>| done.map(|()| Reply::Ok);
    let skills = &board.home.skills;
    let changed = |reply| {
        board.signal.raise();
        reply
    };
    let reply = match request {
        Err(why) => Err(why),
        Ok(request) => match request {
            Request::Shutdown => return Ok(true),
            Request::Status => Ok(Reply::Status {
                protocol: PROTOCOL,
                version: env!("CARGO_PKG_VERSION").into(),
                build: build(),
                running: board.running(),
            }),
            Request::Overview { follow: false } => Ok(Reply::Overview(board.overview())),
            Request::Overview { follow: true } => return overviews(board, stream),
            Request::AddProject { project, create } => ok(board.add_project(project, create)),
            Request::RemoveProject { project } => ok(board.remove_project(&project)),
            Request::AddCard { card } => {
                let done = ok(board.add_card(card));
                board.check_servers();
                done
            }
            Request::ChangeCard { card, kind } => {
                let done = ok(board.change_card(&card, kind));
                board.check_servers();
                done
            }
            Request::CardModels { card } => board.card_models(&card).map(|offers| Reply::CardModels { offers }),
            Request::RemoveCard { card } => ok(board.remove_card(&card)),
            Request::SetSeat { project, card, seat } => ok(board.set_seat(&project, &card, seat)),
            Request::SwitchCard { project, card, on } => ok(board.switch_card(&project, &card, on)),
            Request::Skills => ok(board.check_skills()),
            Request::Skill { id } => skills.view(&id).map(|(skill, files)| Reply::Skill { skill, files }),
            Request::OfferSkills { place } => skills.offers(place.as_deref()).map(|offers| Reply::SkillOffers { offers }),
            Request::AddSkill { path } => changed(skills.propose(Path::new(&path), "you", None).map(|id| Reply::SkillAdded { id })),
            Request::ApproveSkill { id, version } => ok(board.approve_skill(&id, version)),
            Request::RejectSkill { id } => changed(ok(skills.reject(&id))),
            Request::RemoveSkill { name } => ok(board.remove_skill(&name)),
            Request::SwitchSkills { project, names, on } => ok(board.switch_skills(&project, &names, on)),
            Request::SkillFolder { folder: None } => Ok(Reply::SkillFolder { folder: skills.folder().display().to_string() }),
            Request::SkillFolder { folder: Some(folder) } => changed(ok(skills.set_folder(Path::new(&folder)))),
            Request::Discover => Ok(Reply::Found { found: bobs_engine::discover(&bobs_engine::PORTS) }),
            Request::Models { url } => Board::models(&url).map(|models| Reply::Models { models }),
            Request::StartJob { project, text } => board.start_job(&project, &text).map(|job| Reply::Job { job }),
            Request::Job { project, job } => board.get_job(&project, job).map(|job| Reply::Job { job }),
            Request::ResumeJob { project, job, answer } => board.resume_job(&project, job, &answer).map(|job| Reply::Job { job }),
            Request::StopJob { project, job } => ok(board.stop_job(&project, job)),
            Request::Memory { project, change } => board.memory(&project, change).map(|entries| Reply::Memory { entries }),
            Request::Stop { project, card } => ok(board.stop(&project, card.as_deref())),
            Request::Clear { project, card } => ok(board.clear(&project, &card)),
            Request::Send { project, card, text, fresh, follow } => match board.send(&project, &card, &text, fresh, follow) {
                Ok(Sent { runs, watching }) => {
                    send(stream, &Reply::Started { runs })?;
                    return watching.map_or(Ok(()), |w| pass_on(board, &project, &w, stream)).map(|()| false);
                }
                Err(why) => Err(why),
            },
            Request::Guide { text, folder, follow } => match board.guide(&text, folder.as_deref(), follow) {
                Ok(Sent { runs, watching }) => {
                    send(stream, &Reply::Started { runs })?;
                    return watching.map_or(Ok(()), |w| pass_on(board, GUIDE, &w, stream)).map(|()| false);
                }
                Err(why) => Err(why),
            },
            Request::Guided { on } => ok(board.set_guided(on)),
            Request::Watch { project, run, after, recent } => match board.watch(&project, run, after, recent) {
                Ok(watching) => return pass_on(board, &project, &watching, stream).map(|()| false),
                Err(why) => Err(why),
            },
        },
    };
    send(stream, &reply.unwrap_or_else(|message| Reply::Error { message }))?;
    Ok(false)
}

/// Send the overview now and whenever it changes, for as long as the client is there.
fn overviews(board: &Board, stream: &UnixStream) -> io::Result<bool> {
    loop {
        let seen = board.signal.count();
        send(stream, &Reply::Overview(board.overview()))?;
        while !board.signal.wait(seen, QUIET) {
            send(stream, &Reply::Alive)?;
        }
    }
}

/// Send events until the runs have ended, or for as long as the client is there.
fn pass_on(board: &Board, project: &str, watching: &Watching, stream: &UnixStream) -> io::Result<()> {
    let mut after = watching.after;
    loop {
        match board.stored(project, watching, after) {
            Err(message) => return send(stream, &Reply::Error { message }),
            Ok((events, next)) => {
                for event in events {
                    send(stream, &Reply::Event { event })?;
                }
                let Some(next) = next else { break };
                after = next;
            }
        }
    }
    loop {
        match watching.live.recv_timeout(QUIET) {
            Ok(event) => send(stream, &Reply::Event { event })?,
            Err(RecvTimeoutError::Timeout) => send(stream, &Reply::Alive)?,
            // For named runs, this is how their end shows.
            Err(RecvTimeoutError::Disconnected) if !watching.runs.is_empty() => return Ok(()),
            Err(RecvTimeoutError::Disconnected) => {
                let message = "this window couldn't keep up; the work goes on, so watch again".into();
                return send(stream, &Reply::Error { message });
            }
        }
    }
}
