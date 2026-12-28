//! Giving a card another model.

use crate::app::{App, Do, Prompt, Purpose, Typing, address, at_openrouter};
use crate::keys::Key;
use bobs_proto::{Acp, CardKind, Data, ModelOffer, ModelServer, Offered, Request, Subscription};

/// Choosing a card's model.
pub struct Swap {
    pub card: String,
    /// None while they're being asked for.
    pub offers: Option<Vec<ModelOffer>>,
    /// After the offers comes a row to type one.
    pub row: usize,
}

/// Whether a card runs on this now.
pub fn current(kind: &CardKind, offer: &ModelOffer) -> bool {
    match kind {
        CardKind::ModelServer(s) => offer.model.as_ref() == Some(&s.model) && offer.url.as_ref().is_some_and(|url| s.is_at(url)),
        CardKind::OpenRouter(s) => offer.model.as_ref() == Some(&s.model),
        CardKind::ClaudeCode(s) | CardKind::Codex(s) | CardKind::Antigravity(s) => s.model == offer.model,
        CardKind::Acp(s) => s.model == offer.model,
    }
}

impl App {
    /// Show which models the card can have.
    pub fn show_models(&mut self, card: String) -> Vec<Do> {
        self.swap = Some(Swap { card: card.clone(), offers: None, row: 0 });
        vec![Do::Ask(Request::CardModels { card: card.clone() }, Purpose::Offers(card))]
    }

    /// These are what a card can have. `None` if that couldn't be found out.
    pub fn offered(&mut self, card: &str, offers: Option<Vec<ModelOffer>>) {
        let kind = self.card(card).map(|c| c.card.kind.clone());
        if let Some(swap) = self.swap.as_mut().filter(|s| s.card == card) {
            let offers = offers.unwrap_or_default();
            swap.row = offers.iter().position(|o| kind.as_ref().is_some_and(|k| current(k, o))).unwrap_or(0);
            swap.offers = Some(offers);
        }
    }

    fn swapping(&self) -> Option<(String, CardKind)> {
        let card = &self.card(&self.swap.as_ref()?.card)?.card;
        Some((card.name.clone(), card.kind.clone()))
    }

    pub fn swap_key(&mut self, key: Key) -> Vec<Do> {
        let height = self.height;
        let Some(swap) = &mut self.swap else { return Vec::new() };
        let last = swap.offers.as_ref().map_or(0, Vec::len);
        let page = height.saturating_sub(12).max(1);
        let mut chosen = key == Key::Enter;
        match key {
            Key::Char('q') => return vec![Do::Quit],
            Key::Esc | Key::Left | Key::Char('w') => self.swap = None,
            Key::Up | Key::WheelUp | Key::Char('k') => swap.row = swap.row.saturating_sub(1),
            Key::Down | Key::WheelDown | Key::Char('j') => swap.row = (swap.row + 1).min(last),
            Key::PageUp => swap.row = swap.row.saturating_sub(page),
            Key::PageDown => swap.row = (swap.row + page).min(last),
            Key::Home => swap.row = 0,
            Key::End => swap.row = last,
            Key::Char('r') => {
                let card = swap.card.clone();
                return self.show_models(card);
            }
            Key::Click(_, y) => {
                if let Some(row) = crate::view::choice_at(swap.row, last + 1, height, y) {
                    swap.row = row;
                    chosen = true;
                }
            }
            // What's pasted here can only be meant for the last row.
            Key::Paste(_) => {
                self.type_a(Typing::Model);
                return self.typing(key);
            }
            Key::Ctrl('v') | Key::RightClick => return vec![Do::Paste { selected: false }],
            Key::MiddleClick => return vec![Do::Paste { selected: true }],
            _ => {}
        }
        if !chosen {
            return Vec::new();
        }
        let offer = self.swap.as_ref().and_then(|s| s.offers.as_ref()?.get(s.row).cloned());
        match offer {
            Some(offer) => self.swap_to(&offer),
            None => {
                self.type_a(Typing::Model);
                Vec::new()
            }
        }
    }

    fn swap_to(&mut self, offer: &ModelOffer) -> Vec<Do> {
        let Some((card, kind)) = self.swapping() else { return Vec::new() };
        if current(&kind, offer) {
            self.swap = None;
            self.say(format!("{card} runs on that already."), true);
            return Vec::new();
        }
        match (kind, &offer.url, &offer.model) {
            (CardKind::ModelServer(_), Some(url), Some(model)) if offer.context.is_none() => {
                let text: Vec<char> = format!("{url} {model} ").chars().collect();
                self.prompt = Some(Prompt { what: Typing::ModelContext, cursor: text.len(), text });
                Vec::new()
            }
            (kind, ..) => match kind.with_model(offer) {
                Ok(new) => self.swap_kind(card, &kind, new),
                Err(why) => {
                    self.say(why, false);
                    Vec::new()
                }
            },
        }
    }

    fn swap_kind(&mut self, card: String, old: &CardKind, new: CardKind) -> Vec<Do> {
        self.swap = None;
        let name = match &new {
            CardKind::ModelServer(ModelServer { model, .. }) => model.clone(),
            CardKind::OpenRouter(s) => format!("{}{}", s.model, s.data.about()),
            CardKind::ClaudeCode(Subscription { model, .. })
            | CardKind::Codex(Subscription { model, .. })
            | CardKind::Antigravity(Subscription { model, .. })
            | CardKind::Acp(Acp { model, .. }) => model.clone().unwrap_or("its own default model".into()),
        };
        let mut done = format!("{card} now runs on {name}.");
        let mut busy = self.overview.projects.iter().flat_map(|p| &p.running).chain(&self.overview.guide.running);
        if busy.any(|r| r.agent == card) {
            done += " It finishes what it's doing with the old one first.";
        }
        if let (CardKind::ModelServer(ModelServer { vision: true, .. }), CardKind::ModelServer(ModelServer { vision: false, .. })) =
            (old, &new)
        {
            done += &format!(" If it can look at images: bobs model {card} {name} --vision");
        }
        if matches!(new, CardKind::OpenRouter(_)) {
            if self.waiting.contains(&card) {
                // The answers could come the other way round, and then the older choice would stay.
                self.say(format!("{card} is still being changed. Do this again in a moment."), false);
                return Vec::new();
            }
            self.say("Asking OpenRouter about that model...", true);
            self.waiting.push(card.clone());
            let purpose = Purpose::Changed { card: card.clone(), done };
            return vec![Do::Ask(Request::ChangeCard { card, kind: new }, purpose)];
        }
        vec![Do::Ask(Request::ChangeCard { card, kind: new }, Purpose::Tell(done))]
    }

    fn swap_openrouter(&mut self, card: String, old: &CardKind, new: Result<CardKind, String>, data: Option<Data>) -> Vec<Do> {
        match new {
            Ok(CardKind::OpenRouter(mut settings)) => {
                settings.data = data.unwrap_or(settings.data);
                self.swap_kind(card, old, CardKind::OpenRouter(settings))
            }
            Ok(_) => Vec::new(),
            Err(why) => {
                self.say(why, false);
                Vec::new()
            }
        }
    }

    /// The name of a model, or for a model server: its address, and maybe the model and its context size.
    pub fn typed_model(&mut self, what: Typing, text: &str) -> Vec<Do> {
        let Some((card, kind)) = self.swapping() else { return Vec::new() };
        if let CardKind::OpenRouter(_) = &kind {
            return match at_openrouter(text) {
                Ok((model, context, data)) => {
                    let new = kind.with_model(&ModelOffer { model: Some(model), context, ..ModelOffer::default() });
                    self.swap_openrouter(card, &kind, new, data)
                }
                Err(why) => {
                    self.say(why, false);
                    Vec::new()
                }
            };
        }
        let mut words = text.split_whitespace();
        let (first, model) = (words.next().unwrap_or_default(), words.next().map(String::from));
        if !matches!(kind, CardKind::ModelServer(_)) {
            if model.is_some() {
                self.say("A model's name is one word, such as those in the list.", false);
                return Vec::new();
            }
            return self.swap_to(&ModelOffer { model: Some(first.into()), ..ModelOffer::default() });
        }
        let Some(url) = address(first) else {
            self.say("Type the server's address, such as http://127.0.0.1:8001/v1", false);
            return Vec::new();
        };
        let context = words.next().map(|w| w.replace(['.', ','], "").parse::<u64>());
        match (model, context) {
            (Some(model), Some(Ok(context))) => {
                self.swap_to(&ModelOffer { model: Some(model), url: Some(url), context: Some(context), ..ModelOffer::default() })
            }
            (_, Some(Err(_))) | (Some(_), None) if what == Typing::ModelContext => {
                self.say("End with the context size in tokens, such as 32768.", false);
                self.prompt = Some(Prompt { what, cursor: text.chars().count(), text: text.chars().collect() });
                Vec::new()
            }
            (model, _) => {
                self.say("Asking the server which models it has...", true);
                vec![Do::Ask(Request::Models { url: url.clone() }, Purpose::OffersAt { card, url, model })]
            }
        }
    }

    /// What a server has that the owner typed the address of.
    pub fn offered_at(&mut self, card: &str, url: &str, model: Option<&str>, models: Vec<Offered>) -> Vec<Do> {
        let Some(swap) = self.swap.as_mut().filter(|s| s.card == card) else { return Vec::new() };
        let new: Vec<_> = models.into_iter().filter(|m| model.is_none_or(|name| name == m.model)).map(|m| m.at(url)).collect();
        if let [only] = &new[..] {
            return self.swap_to(only);
        }
        if new.is_empty() {
            self.say(if model.is_some() { "That server doesn't have that model." } else { "That server has no model loaded." }, false);
            return Vec::new();
        }
        let offers = swap.offers.get_or_insert_default();
        offers.retain(|o| !new.contains(o));
        swap.row = offers.len();
        let text = format!("That server has {} models. Pick one.", new.len());
        offers.extend(new);
        self.say(text, true);
        Vec::new()
    }
}
