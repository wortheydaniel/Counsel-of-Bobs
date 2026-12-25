//! The lead hands work to the other cards: it ends an answer with lines such as `HAND reviewer: check the change`,
//! the cards do it in their own chats, and the lead goes on with their reports.
//!
//! Plain text works the same for every kind of agent, whatever tools it has.

use crate::board::{Member, Message, start};
use crate::plan::shorten;
use crate::work::Job;
use bobs_proto::{EndState, Role, What, valid_name};
use std::collections::BTreeSet;
use std::sync::mpsc::{Sender, channel};
use std::sync::{MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

/// How much of a report the lead gets, in bytes.
const REPORT: usize = 16_000;

#[derive(Debug, PartialEq)]
pub struct Hand {
    /// A role, or a card's name.
    pub to: String,
    pub task: String,
}

/// The work that an answer hands out. Each piece goes on until the next one.
pub fn read(answer: &str) -> Vec<Hand> {
    let mut hands: Vec<Hand> = Vec::new();
    for line in answer.lines() {
        if let Some((to, task)) = begins(line) {
            hands.push(Hand { to, task: task.into() });
        } else if let Some(hand) = hands.last_mut() {
            hand.task.push('\n');
            hand.task.push_str(line);
        }
    }
    for hand in &mut hands {
        hand.task = hand.task.trim().into();
    }
    hands.retain(|h| !h.task.is_empty());
    hands
}

fn begins(line: &str) -> Option<(String, &str)> {
    let marks = [' ', '*', '-', '`', '#', '>'];
    let (to, task) = line.trim_start_matches(marks).strip_prefix("HAND ")?.split_once(':')?;
    let to = to.trim_matches(marks).to_lowercase();
    valid_name(&to).then_some((to, task.trim_start_matches(['*', '`', ' '])))
}

/// What the work is for, and the cards that can do it, best first.
type Choice = Result<(Role, Vec<Member>), String>;

struct Report {
    who: String,
    text: String,
}

impl Job {
    /// Have the work done, and return what to tell the lead. What only looks happens at the same time; what changes
    /// the project goes one by one.
    pub fn hand_out(&self, hands: Vec<Hand>) -> String {
        let (mut workers, mut lookers) = (Vec::new(), Vec::new());
        for (i, hand) in hands.into_iter().enumerate() {
            let choice = self.choose(&hand.to);
            let works = matches!(choice, Ok((Role::Worker, _)));
            if works { &mut workers } else { &mut lookers }.push((i, hand, choice));
        }
        // `picking` is dropped once a card is picked, so the next piece of work can pick from the rest.
        let have_done = |(i, hand, choice): (usize, Hand, Choice), picking: &mut Option<Sender<()>>| {
            let report = match choice {
                Ok((role, cards)) => self.have_done(&hand, role, cards, picking),
                Err(why) => Report { who: hand.to, text: why },
            };
            (i, report)
        };
        let mut reports = thread::scope(|scope| {
            let groups = [workers].into_iter().chain(lookers.into_iter().map(|l| vec![l]));
            let start = |group: Vec<_>| {
                let (picking, picked) = channel();
                let work = move || {
                    let mut picking = Some(picking);
                    group.into_iter().map(|one| have_done(one, &mut picking)).collect::<Vec<_>>()
                };
                let thread = scope.spawn(work);
                let _ = picked.recv();
                thread
            };
            let all: Vec<_> = groups.map(start).collect();
            let none =
                || vec![(usize::MAX, Report { who: "bobs".into(), text: "This failed because of a mistake in bobs itself.".into() })];
            all.into_iter().flat_map(|t| t.join().unwrap_or_else(|_| none())).collect::<Vec<_>>()
        });
        reports.sort_by_key(|(i, _)| *i);
        let mut out = String::from("(This is from bobs, not your owner. Here's what your team reports. Go on from here.)");
        for (_, Report { who, text }) in reports {
            let text = shorten(&text, REPORT);
            out += &format!("\n\n## {who}\n\n{text}");
            self.event(What::Asked { text, repeat: false, by: Some(who) });
        }
        out
    }

    /// The cards for a role or a name, best first.
    fn choose(&self, to: &str) -> Choice {
        if let Some(role) = Role::parse(to) {
            let mut cards: Vec<_> = self.helpers.iter().filter(|m| m.seat.has(role)).cloned().collect();
            // Nobody should check their own work if there's someone else.
            let worked = self.worked();
            let own = |m: &Member| role == Role::Reviewer && worked.contains(&m.card.name);
            cards.sort_by_cached_key(|m| (own(m), m.seat.priority, m.card.name.clone()));
            if cards.iter().any(|m| !own(m)) {
                cards.retain(|m| !own(m));
            }
            return if cards.is_empty() {
                Err(format!("Nobody else here has the role {to}, so this wasn't done."))
            } else {
                Ok((role, cards))
            };
        }
        let card = self.helpers.iter().find(|m| m.card.name == to).ok_or(format!("There's no {to} here, so this wasn't done."))?;
        let role = if card.seat.has(Role::Worker) { Role::Worker } else { card.seat.roles[0] };
        Ok((role, vec![card.clone()]))
    }

    /// Give the work to the first free card. If that one fails, the next one gets it.
    fn have_done(&self, hand: &Hand, role: Role, mut left: Vec<Member>, picking: &mut Option<Sender<()>>) -> Report {
        let (mut task, mut waited, mut failed) = (hand.task.clone(), false, Vec::new());
        while !left.is_empty() && !self.stop.is_stopped() {
            let started = {
                let mut open = self.place.lock();
                left.iter().position(|m| open.busy(&m.card.name, false).is_none()).map(|at| {
                    let member = left.remove(at);
                    let after = open.log.last_seq();
                    let message = Message {
                        text: &task,
                        ask: task.clone(),
                        repeat: false,
                        fresh: false,
                        // Only the lead's own right to change things can be passed on.
                        helps: Some((self.card.name.clone(), role, role == Role::Worker && self.turn.changes)),
                        part: None,
                        guide: None,
                    };
                    let started = start(&self.home, &self.place, &mut open, &member, &[], false, message).map(|s| {
                        let stop = open.active(s.run).map(|a| a.stop.clone());
                        (open.watch(vec![s.run], after), stop)
                    });
                    (member, started)
                })
            };
            drop(picking.take());
            let Some((member, started)) = started else {
                if !waited {
                    waited = true;
                    let names: Vec<_> = left.iter().map(|m| m.card.name.as_str()).collect();
                    self.note(format!("Waiting for {} to be free.", names.join(" or ")));
                }
                thread::sleep(Duration::from_millis(100));
                continue;
            };
            let name = member.card.name;
            if role == Role::Worker {
                self.worked().insert(name.clone());
            }
            self.note(format!("{name} does this as {} (priority {}).", role.name(), member.seat.priority));
            let (state, text) = match started {
                Err(why) => (EndState::Error, why),
                Ok((watching, stop)) => {
                    let _hook = stop.map(|s| self.stop.on_stop(move || s.stop()));
                    let mut events = watching.live.iter().map(|e| e.what);
                    events
                        .find_map(|what| if let What::Ended { state, text } = what { Some((state, text)) } else { None })
                        .unwrap_or((EndState::Error, "bobs lost track of it".into()))
                }
            };
            match state {
                EndState::Done | EndState::Blocked => return Report { who: name, text },
                EndState::Stopped => return Report { who: name, text: "Your owner stopped this before it was done.".into() },
                EndState::Error => {
                    self.note(format!("{name} failed: {text}"));
                    if failed.is_empty() && role == Role::Worker {
                        task += "\n\n(Another agent began this and failed. Look at what's already there first.)";
                    }
                    failed.push(format!("{name} failed: {text}"));
                }
            }
        }
        failed.push("So this wasn't done.".into());
        Report { who: hand.to.clone(), text: failed.join("\n") }
    }

    fn worked(&self) -> MutexGuard<'_, BTreeSet<String>> {
        self.worked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn note(&self, text: String) {
        self.event(What::Note { text });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_is_read_from_the_end_of_an_answer() {
        let text = "I'll fix it, HAND in hand.\n\n**HAND worker:** Fix a.py.\nKeep the tests.\n- HAND qwen: look at b\nHAND nobody at all: x\nHAND reviewer:";
        let hand = |to: &str, task: &str| Hand { to: to.into(), task: task.into() };
        assert_eq!(read(text), [hand("worker", "Fix a.py.\nKeep the tests."), hand("qwen", "look at b\nHAND nobody at all: x")]);
        assert_eq!(read("All done."), []);
        let long = shorten(&"é".repeat(20_000), REPORT);
        assert!(long.len() < REPORT + 100 && long.contains("left out"));
    }
}
