//! Who people are: numbers, hidden ids (LIDs), names, and the mentions in a text.

use std::collections::HashMap;

use crate::types::ContactInfo;
use crate::{Jid, Server};

use crate::bridge::dialect::Dialect;
use crate::bridge::engine::Bridge;
use crate::bridge::event::Account;

pub fn jid(text: &str) -> Option<Jid> {
    text.parse().ok().filter(|jid: &Jid| !jid.user.is_empty())
}

pub fn skip(chat: &Jid) -> bool {
    chat.user.is_empty() || matches!(chat.server, Server::Broadcast | Server::Newsletter)
}

pub fn digits(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

/// Lower case without accents, for search and order.
pub fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|char| match char {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'ê' | 'è' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            other => other,
        })
        .collect()
}

pub fn cut(text: &str, max: usize) -> &str {
    let end = (0..=max.min(text.len())).rev().find(|&at| text.is_char_boundary(at)).unwrap_or(0);
    &text[..end]
}

/// Saved name, the verified name that the chat keeps, the business name of the contact.
pub fn person_name(contact: &ContactInfo, business: &str) -> String {
    [contact.full_name.as_str(), &contact.first_name, business, &contact.business_name]
        .into_iter()
        .find(|name| !name.is_empty())
        .unwrap_or("")
        .to_owned()
}

#[derive(Clone)]
pub struct Mention {
    pub user: String,
    pub jid: String,
    pub name: String,
    pub me: bool,
    pub all: bool,
}

/// Names already found while one answer is built.
#[derive(Default)]
pub struct Seen {
    mentions: HashMap<String, Option<Mention>>,
    senders: HashMap<(String, String), String>,
    quotes: HashMap<String, String>,
}

fn word(byte: Option<&u8>) -> bool {
    byte.is_some_and(|byte| *byte == b'_' || byte.is_ascii_alphanumeric())
}

fn starts_word(text: &str, at: usize) -> bool {
    text.as_bytes()[at] == b'@' && (at == 0 || !word(text.as_bytes().get(at - 1)))
}

pub fn all_at(text: &str, at: usize) -> bool {
    starts_word(text, at) && text.as_bytes()[at..].starts_with(b"@all") && !word(text.as_bytes().get(at + 4))
}

/// The digits of the `@` at this place, five or more.
pub fn mention_at(text: &str, at: usize) -> Option<&str> {
    if !starts_word(text, at) {
        return None;
    }
    let bytes = &text.as_bytes()[at + 1..];
    let length = bytes.iter().take_while(|byte| byte.is_ascii_digit()).count();
    (length >= 5 && !word(bytes.get(length))).then(|| &text[at + 1..at + 1 + length])
}

fn ats(text: &str) -> impl Iterator<Item = usize> + '_ {
    text.bytes().enumerate().filter(|(_, byte)| *byte == b'@').map(|(at, _)| at)
}

pub fn with_mentions(text: &str, mentions: &[Mention]) -> String {
    if mentions.is_empty() {
        return text.to_owned();
    }
    let (mut out, mut from) = (String::with_capacity(text.len()), 0);
    for at in ats(text) {
        if let Some(user) = mention_at(text, at)
            && let Some(mention) = mentions.iter().find(|mention| mention.user == user)
        {
            out.push_str(&text[from..=at]);
            out.push_str(&mention.name);
            from = at + 1 + user.len();
        }
    }
    out.push_str(&text[from..]);
    out
}

impl Bridge {
    pub fn me(&'static self) -> Option<Jid> {
        self.cli.store.device().jid.as_ref().map(Jid::to_non_ad)
    }

    pub fn me_text(&'static self) -> String {
        self.me().map(|me| me.to_string()).unwrap_or_default()
    }

    pub fn stored(&'static self) -> bool {
        self.cli.store.device().jid.is_some()
    }

    pub fn account(&'static self) -> Account {
        let device = self.cli.store.device();
        let Some(jid) = &device.jid else { return Account::default() };
        Account {
            jid: jid.to_non_ad().to_string(),
            phone: jid.user.clone(),
            name: device.push_name.clone(),
            lid: device.lid.as_ref().map(|lid| lid.to_non_ad().to_string()).unwrap_or_default(),
            business: device.business_name.clone(),
        }
    }

    /// The number when the hidden id's number is known: one person is one chat.
    pub fn norm(&'static self, jid: &Jid) -> Jid {
        let jid = jid.to_non_ad();
        if jid.server != Server::Lid {
            return jid;
        }
        self.cli.store.with(|db| db.pn_for_lid(&jid)).ok().flatten().map(|pn| pn.to_non_ad()).unwrap_or(jid)
    }

    pub fn mine(&'static self, jid: &Jid) -> bool {
        let device = self.cli.store.device();
        !jid.user.is_empty() && [&device.jid, &device.lid].into_iter().flatten().any(|own| own.user == jid.user)
    }

    pub fn contact(&'static self, jid: &Jid) -> ContactInfo {
        let named = |contact: &ContactInfo| !person_name(contact, "").is_empty();
        self.cli
            .store
            .with(|db| {
                let contact = db.contact(jid)?;
                if contact.as_ref().is_some_and(named) || !matches!(jid.server, Server::User | Server::Lid) {
                    return Ok(contact);
                }
                if let Some(other) = db.alternate_jid(jid)?
                    && let Some(mut other) = db.contact(&other)?
                    && (named(&other) || contact.is_none())
                {
                    if let Some(contact) = contact.filter(|_| other.push_name.is_empty()) {
                        other.push_name = contact.push_name;
                    }
                    return Ok(Some(other));
                }
                Ok::<_, crate::store::StoreError>(contact)
            })
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub fn contact_name(&'static self, jid: &Jid) -> String {
        person_name(&self.contact(jid), "")
    }

    pub fn business_name(&'static self, jid: &Jid) -> String {
        self.db.one("SELECT biz_name FROM chats WHERE jid = ?", [jid.to_string()], |row| row.get(0)).unwrap_or_default()
    }

    /// Empty for you, the name, `~push name`, or the number.
    pub fn sender_name(&'static self, jid: &Jid, push: &str) -> String {
        if self.mine(jid) {
            return String::new();
        }
        let contact = self.contact(jid);
        let name = person_name(&contact, &self.business_name(jid));
        if !name.is_empty() {
            return name;
        }
        if self.profile.dialect == Dialect::Plain && !contact.push_name.is_empty() {
            return contact.push_name;
        }
        match if push.is_empty() { &contact.push_name } else { push } {
            "" if jid.server == Server::User => format!("+{}", jid.user),
            "" => String::new(),
            push => format!("~{push}"),
        }
    }

    pub fn push_of(&'static self, sender: &str) -> String {
        self.db
            .one(
                "SELECT push_name FROM messages WHERE (sender = ?1 OR wa_sender = ?1) AND push_name != '' ORDER BY ts DESC LIMIT 1",
                [sender],
                |row| row.get(0),
            )
            .unwrap_or_default()
    }

    pub fn quote_name(&'static self, from: &str) -> String {
        let Some(jid) = jid(from) else { return String::new() };
        let push =
            if !self.mine(&jid) && self.contact_name(&jid).is_empty() { self.push_of(from) } else { String::new() };
        self.sender_name(&jid, &push)
    }

    pub fn sender_name_seen(&'static self, sender: &str, push: &str, seen: &mut Seen) -> String {
        seen.senders
            .entry((sender.to_owned(), push.to_owned()))
            .or_insert_with(|| jid(sender).map(|jid| self.sender_name(&jid, push)).unwrap_or_default())
            .clone()
    }

    pub fn quote_name_seen(&'static self, from: &str, seen: &mut Seen) -> String {
        seen.quotes.entry(from.to_owned()).or_insert_with(|| self.quote_name(from)).clone()
    }

    pub fn mentions(&'static self, text: &str, seen: &mut Seen) -> Vec<Mention> {
        let mut found: Vec<Mention> = Vec::new();
        for at in ats(text) {
            let user = if all_at(text, at) { Some("all") } else { mention_at(text, at) };
            let Some(user) = user.filter(|user| found.iter().all(|mention| mention.user != *user)) else { continue };
            if user == "all" {
                found.push(Mention {
                    user: "all".to_owned(),
                    jid: String::new(),
                    name: String::new(),
                    me: false,
                    all: true,
                });
            } else if let Some(mention) = seen.mentions.entry(user.to_owned()).or_insert_with(|| self.mention(user)) {
                found.push(mention.clone());
            }
        }
        found
    }

    fn mention(&'static self, user: &str) -> Option<Mention> {
        let device = self.cli.store.device();
        let me = device.jid.as_ref()?.to_non_ad();
        if user == me.user || device.lid.as_ref().is_some_and(|lid| lid.user == user) {
            return Some(Mention {
                user: user.to_owned(),
                jid: me.to_string(),
                name: device.push_name.clone(),
                me: true,
                all: false,
            });
        }
        let (lid, pn) = (Jid::new(user, Server::Lid), Jid::new(user, Server::User));
        let known = self.norm(&lid);
        let who = if known.server == Server::User {
            known
        } else if !self.contact_name(&pn).is_empty() {
            pn
        } else if !self.contact_name(&lid).is_empty() || !self.push_of(&lid.to_string()).is_empty() {
            lid
        } else if !self.push_of(&pn.to_string()).is_empty() || user.len() <= 13 {
            pn
        } else {
            return None;
        };
        let who_text = who.to_string();
        let push = if self.contact_name(&who).is_empty() { self.push_of(&who_text) } else { String::new() };
        Some(Mention {
            user: user.to_owned(),
            name: self.sender_name(&who, &push),
            jid: who_text,
            me: false,
            all: false,
        })
    }

    /// The chat as WhatsApp names it: a request with the other id would mean another chat.
    pub fn wa_jid(&'static self, chat: &str) -> Option<Jid> {
        self.db
            .one("SELECT wa_jid FROM chats WHERE jid = ?", [chat], |row| row.get::<_, String>(0))
            .and_then(|wa| jid(&wa))
            .or_else(|| jid(chat))
    }
}
