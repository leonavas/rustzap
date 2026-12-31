//! People and groups: names, pictures, the info panel, the search, and what the app asks from the database.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::appstate::Patch;
use crate::info::{self, PictureQuery};
use crate::net::Trust;
use crate::net::http::{Cancel, Client, Options, Request, Url};
use crate::types::{BusinessProfile, GroupInfo, GroupParticipant, IsOnWhatsApp, VerifiedName};
use crate::{Error, Jid, Server};
use rusqlite::params;

use crate::bridge::dialect::Cmd;
use crate::bridge::engine::Bridge;
use crate::bridge::event::Event;
use crate::bridge::files;
use crate::bridge::json::Value;
use crate::bridge::json::obj;
use crate::bridge::names::{digits, fold, jid, person_name};
use crate::bridge::out::lock;
use crate::bridge::picture::{self, AVATAR};
use crate::bridge::preview::is_public;
use crate::bridge::process;
use crate::bridge::queue::{Pool, go, within};
use crate::bridge::time::{now, zone_offset};

const MAX_NAME: usize = 25;
const MAX_ABOUT: usize = 139;
const DAY: Duration = Duration::from_secs(24 * 3600);
const ANSWER: Duration = Duration::from_secs(20);

pub struct People {
    avatars: Pool,
    wanted: Mutex<HashMap<String, bool>>,
    /// Asked while there was no connection.
    parked: Mutex<HashMap<String, bool>>,
    names_due: AtomicBool,
    naming: Mutex<()>,
    asked_level: Mutex<HashSet<String>>,
    pictures: OnceLock<Client>,
}

impl Default for People {
    fn default() -> Self {
        Self {
            avatars: Pool::new(1, 4096),
            wanted: Mutex::default(),
            parked: Mutex::default(),
            names_due: AtomicBool::new(false),
            naming: Mutex::default(),
            asked_level: Mutex::default(),
            pictures: OnceLock::new(),
        }
    }
}

fn late<T>(answer: Option<crate::Result<T>>) -> Result<T, String> {
    answer.ok_or("the server did not answer in time")?.map_err(|error| error.to_string())
}

fn is_hidden(error: &Error) -> bool {
    matches!(error, Error::Info(info::Error::ProfilePictureNotSet | info::Error::ProfilePictureUnauthorized))
}

fn verified_name(verified: Option<&VerifiedName>) -> String {
    verified.and_then(|verified| verified.details.verified_name.clone()).unwrap_or_default()
}

/// Only what people type in a number.
pub fn looks_like_phone(text: &str) -> bool {
    text.bytes().all(|byte| byte.is_ascii_digit() || b"+-() ".contains(&byte))
}

/// Every country code has three digits, but for these and for `1` and `7`.
const SHORT_CODES: &str = "20 27 30 31 32 33 34 36 39 40 41 43 44 45 46 47 48 49 51 52 53 54 55 56 57 58 60 61 62 63 64 65 66 81 82 84 86 90 91 92 93 94 95 98";
const ITALY: &str = "39";
const BRAZIL: &str = "55";

/// The country code, and the rest.
fn country(number: &str) -> (&str, &str) {
    let length = match number.get(..2) {
        Some(start) if start.starts_with(['1', '7']) => 1,
        Some(start) if SHORT_CODES.split(' ').any(|code| code == start) => 2,
        _ => 3,
    };
    number.split_at_checked(length).unwrap_or((number, ""))
}

/// How many digits a number has without its country, at most.
fn national_length(own: &str) -> usize {
    match country(own) {
        (BRAZIL, _) => 11,
        (_, rest) => rest.len(),
    }
}

/// A number typed as one, with the country of the user's own number when that is left out.
pub fn full_number(text: &str, own: &str) -> String {
    let digits = digits(text);
    let (code, rest) = country(own);
    if text.trim_start().starts_with('+') || rest.is_empty() {
        return digits;
    }
    // No country code starts with 0: it is the prefix to call inside the country, or part of the number.
    let national = match digits.strip_prefix('0') {
        Some(_) if digits.starts_with("00") => return digits.trim_start_matches('0').to_owned(),
        Some(short) if code != ITALY && !rest.starts_with('0') => short,
        _ => &digits,
    };
    if digits.starts_with('0') || national.len() <= national_length(own) { format!("{code}{national}") } else { digits }
}

pub fn like(text: &str) -> String {
    format!("%{}%", text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"))
}

fn encoded(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => char::from(byte).to_string(),
            b' ' => "+".to_owned(),
            byte => format!("%{byte:02X}"),
        })
        .collect()
}

pub struct Contact {
    pub jid: String,
    pub name: String,
    pub phone: String,
    push: String,
}

impl Bridge {
    pub fn own_number(&'static self) -> String {
        self.me().map(|me| me.user).unwrap_or_default()
    }

    // ---- pictures

    fn picture_client(&'static self) -> &'static Client {
        self.people.pictures.get_or_init(|| {
            let trust = self.cli.config.endpoint.trust.clone();
            let local_server = matches!(trust, Trust::Only(_));
            let mut options = Options::new(trust);
            options.allow = Box::new(move |address| local_server || is_public(address));
            Client::new(options)
        })
    }

    fn fetch_picture(&'static self, url: &str, path: &Path) -> Result<(), String> {
        let text = |error: std::io::Error| error.to_string();
        let cancel = Cancel::after(Duration::from_secs(60));
        let mut answer =
            self.picture_client().send(Request::get(Url::parse(url).map_err(text)?, &[]), &cancel).map_err(text)?;
        if answer.status != 200 {
            return Err(format!("HTTP {}", answer.status));
        }
        let data = answer.read_to_vec(AVATAR.max_len as usize).map_err(text)?;
        AVATAR.save(path, &data).map(drop).ok_or_else(|| "not a picture for the app".to_owned())
    }

    pub fn avatar_file(&'static self, person: &str) -> std::path::PathBuf {
        self.avatar_dir().join(files::jid_name(person) + ".jpg")
    }

    pub fn want_avatar(&'static self, person: String, force: bool) {
        let waiting = {
            let mut wanted = lock(&self.people.wanted);
            let waiting = wanted.contains_key(&person);
            *wanted.entry(person.clone()).or_default() |= force;
            waiting
        };
        if waiting || person.is_empty() {
            return;
        }
        let job = person.clone();
        let taken = self.people.avatars.offer(move || {
            let force = lock(&self.people.wanted).remove(&job).unwrap_or(false);
            self.avatar(&job, force);
        });
        if !taken {
            lock(&self.people.wanted).remove(&person);
        }
    }

    pub fn ask_parked_avatars(&'static self) {
        let parked = std::mem::take(&mut *lock(&self.people.parked));
        for (person, force) in parked {
            self.want_avatar(person, force);
        }
    }

    /// The small picture, asked at most one time each day.
    fn avatar(&'static self, person: &str, force: bool) {
        let path = self.avatar_file(person);
        let none = path.with_extension("none");
        let fresh = |path: &Path| !force && files::age(path).is_some_and(|age| age < DAY);
        let tell = |path: &str, changed: bool| self.emit(&Event::Avatar { jid: person, path, changed });
        if fresh(&path) {
            return tell(&files::text(&path), false);
        }
        if fresh(&none) {
            return tell("", false);
        }
        let Some(who) = jid(person).filter(|who| *who != Jid::psa()) else { return tell("", false) };
        if !self.cli.is_connected() {
            *lock(&self.people.parked).entry(person.to_owned()).or_default() |= force;
            return;
        }
        match self.cli.profile_picture(&who, &PictureQuery { preview: true, ..PictureQuery::default() }) {
            Err(error) if !is_hidden(&error) => log::warn!("avatar: {error}"),
            Ok(Some(picture)) => match self.fetch_picture(&picture.url, &path) {
                Ok(()) => {
                    let _ = std::fs::remove_file(none);
                    tell(&files::text(&path), force);
                    std::thread::sleep(Duration::from_millis(120));
                }
                Err(error) => log::warn!("avatar: {error}"),
            },
            _ => {
                let _ = std::fs::remove_file(path);
                let _ = files::write(&none, b"");
                tell("", false);
            }
        }
    }

    /// The picture in full size, kept under the id that WhatsApp gives it.
    fn photo(&'static self, chat: &str, who: &Jid) {
        let tell = |path: &str, failed: bool| self.emit(&Event::Photo { chat, path, failed });
        if *who == Jid::psa() {
            return tell("", false);
        }
        let picture = match self.cli.profile_picture(who, &PictureQuery::default()) {
            Ok(Some(picture)) if !picture.url.is_empty() => picture,
            Err(error) if is_hidden(&error) => return tell("", false),
            other => {
                log::warn!("photo: {:?}", other.err());
                return tell("", true);
            }
        };
        let start = format!("photo_{}_", files::jid_name(chat));
        let id: String = picture.id.chars().filter(char::is_ascii_alphanumeric).collect();
        let name = format!("{start}{id}.jpg");
        let path = self.media_dir().join(&name);
        if !files::seen(&path) {
            if let Err(error) = self.fetch_picture(&picture.url, &path) {
                log::warn!("photo: {error}");
                return tell("", true);
            }
            for entry in std::fs::read_dir(self.media_dir()).into_iter().flatten().flatten() {
                if entry.file_name().to_str().is_some_and(|old| old.starts_with(&start) && old != name) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        tell(&files::text(&path), false);
    }

    // ---- groups

    fn is_mine(&'static self, person: &GroupParticipant) -> bool {
        [Some(&person.jid), person.phone_number.as_ref(), person.lid.as_ref()]
            .into_iter()
            .flatten()
            .any(|jid| self.mine(jid))
    }

    fn number_of(&'static self, person: &GroupParticipant) -> Jid {
        person.phone_number.clone().unwrap_or_else(|| self.norm(&person.jid))
    }

    pub fn sync_groups(&'static self) {
        let groups = match self.cli.joined_groups() {
            Ok(groups) => groups,
            Err(error) => return log::warn!("groups: {error}"),
        };
        let mut joined = HashSet::new();
        for group in &groups {
            let chat = group.jid.to_string();
            self.set_disappearing(&chat, group.disappearing_timer, now());
            let admin = group
                .participants
                .iter()
                .any(|person| (person.is_admin || person.is_super_admin) && self.is_mine(person));
            let read_only = self.db.read_only_stored(if group.announce && !admin { "admins" } else { "" });
            self.db.exec(
                "INSERT INTO chats (jid, name, read_only) VALUES (?, ?, ?)
                ON CONFLICT (jid) DO UPDATE SET name = excluded.name, read_only = excluded.read_only",
                [&chat, &group.name.name, read_only],
            );
            joined.insert(chat);
        }
        for chat in self.db.rows("SELECT jid FROM chats WHERE jid LIKE '%@g.us'", [], |row| row.get::<_, String>(0)) {
            if !joined.contains(&chat) {
                self.db.exec("UPDATE chats SET read_only = ? WHERE jid = ?", [self.db.read_only_stored("left"), &chat]);
            }
        }
        self.touch_chats();
    }

    /// Who can be written after an `@`.
    pub fn members(&'static self, chat: &str) {
        let Some(group) = jid(chat).filter(Jid::is_group).and_then(|group| self.wa_group_info(&group, ANSWER).ok())
        else {
            return;
        };
        let mut members: Vec<(String, Value)> = group
            .participants
            .iter()
            .filter(|person| !self.is_mine(person))
            .map(|person| {
                let number = self.number_of(person);
                let phone = if number.server == Server::User { number.user.as_str() } else { "" };
                let name = self.sender_name(&number, &person.display_name);
                let rank = match name.as_bytes().first() {
                    Some(b'~') => "1",
                    Some(b'+') | None => "2",
                    _ => "0",
                };
                let user = if phone.is_empty() { &person.jid.user } else { phone };
                (
                    format!("{rank}{}", fold(&name)),
                    obj! {"jid": number.to_string(), "name": &name, "phone": phone, "user": user},
                )
            })
            .collect();
        members.sort_by(|left, right| left.0.cmp(&right.0));
        let members: Vec<Value> = members.into_iter().map(|(_, member)| member).collect();
        self.emit(&Event::Plain("members", obj! {"chat": chat, "members": members}));
    }

    fn short_name(&'static self, person: &Jid) -> String {
        let contact = self.contact(person);
        [contact.first_name, contact.full_name, contact.business_name]
            .into_iter()
            .find(|name| !name.is_empty())
            .unwrap_or_else(|| {
                if person.server == Server::User { format!("+{}", person.user) } else { person.user.clone() }
            })
    }

    /// One line for each chat of the "forward to" list: the about of a person, the members of a group.
    pub fn chat_subs(&'static self) {
        let mut subs: BTreeMap<String, String> = BTreeMap::new();
        let cli = self.cli.clone();
        for group in late(within(ANSWER, move || cli.joined_groups())).unwrap_or_default() {
            let (own, others): (Vec<_>, Vec<_>) = group.participants.iter().partition(|person| self.is_mine(person));
            let mut names: Vec<String> = others.iter().map(|person| self.short_name(&self.number_of(person))).collect();
            names.sort_by_key(|name| fold(name));
            names.truncate(30);
            if !own.is_empty() {
                names.push("\0you".to_owned());
            }
            subs.insert(group.jid.to_string(), names.join(", "));
        }
        let users: Vec<Jid> = self
            .db
            .rows("SELECT jid FROM chats WHERE jid LIKE '%@s.whatsapp.net'", [], |row| row.get::<_, String>(0))
            .iter()
            .filter_map(|chat| jid(chat).filter(|person| !self.mine(person) && *person != Jid::psa()))
            .collect();
        if !users.is_empty() {
            let cli = self.cli.clone();
            match late(within(ANSWER, move || cli.user_info(&users))) {
                Ok(info) => subs.extend(
                    info.into_iter()
                        .filter(|(_, info)| !info.status.is_empty())
                        .map(|(person, info)| (self.norm(&person).to_string(), info.status)),
                ),
                Err(error) => log::warn!("chat subs: {error}"),
            }
        }
        let subs = Value::Obj(subs.into_iter().map(|(chat, text)| (chat.into(), text.into())).collect());
        self.emit(&Event::Plain("chat_subs", obj! {"subs": subs}));
    }

    // ---- businesses

    /// The level tells the check next to the name; `none` says that WhatsApp was asked.
    pub fn set_verified(&'static self, chat: &str, verified: Option<&VerifiedName>) {
        let level =
            verified.map(|verified| verified.level.as_str()).filter(|level| !level.is_empty()).unwrap_or("none");
        if self.db.exec("UPDATE chats SET verified = ?1 WHERE jid = ?2 AND verified != ?1", [level, chat]) > 0 {
            self.touch_chats();
        }
    }

    pub fn set_business_name(&'static self, chat: &str, name: &str) {
        if !name.is_empty()
            && self.db.exec("UPDATE chats SET biz_name = ?1 WHERE jid = ?2 AND biz_name != ?1", [name, chat]) > 0
        {
            self.touch_chats();
        }
    }

    /// A history sync brings chats by the hundred: one round, some seconds later, asks for all.
    pub fn want_business_names(&'static self) {
        if !self.people.names_due.swap(true, Ordering::AcqRel) {
            go(move || {
                std::thread::sleep(Duration::from_secs(10));
                let _one = lock(&self.people.naming);
                self.people.names_due.store(false, Ordering::Release);
                if self.cli.is_connected() && self.stored() {
                    self.ask_business_names();
                }
            });
        }
    }

    fn ask_business_names(&'static self) {
        let people: Vec<Jid> = self
            .db
            .rows("SELECT jid FROM chats WHERE verified = '' AND jid LIKE '%@s.whatsapp.net'", [], |row| {
                row.get::<_, String>(0)
            })
            .iter()
            .filter_map(|chat| jid(chat))
            .filter(|person| *person != Jid::psa() && !self.mine(person) && self.contact_name(person).is_empty())
            .collect();
        for (round, batch) in people.chunks(50).enumerate() {
            if round > 0 {
                std::thread::sleep(Duration::from_secs(3));
            }
            let info: HashMap<Jid, Option<VerifiedName>> = match self.cli.user_info(batch) {
                Ok(info) => info.into_iter().map(|(person, info)| (self.norm(&person), info.verified_name)).collect(),
                Err(error) => return log::warn!("business names: {error}"),
            };
            for person in batch {
                let (chat, verified) = (person.to_string(), info.get(person).and_then(Option::as_ref));
                self.set_verified(&chat, verified);
                let contact = self.contact(person);
                if verified.is_some() {
                    self.set_business_name(&chat, &verified_name(verified));
                } else if contact.full_name.is_empty() && contact.first_name.is_empty() {
                    self.set_business_name(&chat, &contact.business_name);
                }
            }
        }
    }

    /// The first time that the chat of a business opens.
    fn level_once(&'static self, chat: String) {
        let Some(person) = jid(&chat).filter(|person| person.server == Server::User && *person != Jid::psa()) else {
            return;
        };
        if !self.stored() || !lock(&self.people.asked_level).insert(chat.clone()) {
            return;
        }
        let unknown = self.db.exists("SELECT 1 FROM chats WHERE jid = ? AND verified = ''", [&chat]);
        if !unknown || self.contact(&person).business_name.is_empty() {
            return;
        }
        match self.cli.user_info(&[person]) {
            Ok(info) => {
                for (_, info) in &info {
                    self.set_verified(&chat, info.verified_name.as_ref());
                    self.set_business_name(&chat, &verified_name(info.verified_name.as_ref()));
                }
            }
            Err(error) => {
                log::warn!("verified name: {error}");
                lock(&self.people.asked_level).remove(&chat);
            }
        }
    }

    // ---- the info panel

    pub fn show_profile(&'static self, chat: &str) {
        let Some(who) = jid(chat) else { return };
        let mut profile = obj! {"chat": chat};
        let count = |filter: &str| {
            self.db.one(&format!("SELECT count(*) FROM {filter}"), [chat], |row| row.get::<_, i64>(0)).unwrap_or(0)
        };
        profile.put(
            "counts",
            obj! {
                "media": count("media WHERE chat = ? AND kind IN ('image', 'video')"),
                "docs": count("media WHERE chat = ? AND kind = 'document'"),
                "links": count("messages WHERE chat = ? AND ({text} LIKE '%http://%' OR {text} LIKE '%https://%')"),
            },
        );
        profile.put("starred", count("messages WHERE chat = ? AND starred = 1"));
        if who == Jid::psa() {
            profile.put("name", "WhatsApp");
            profile.put("official", true);
        } else if who.is_group() {
            match self.wa_group_info(&who, ANSWER) {
                Ok(group) => self.group_profile(&mut profile, &group),
                Err(error) => profile.put("error", error),
            }
        } else {
            self.person_profile(&mut profile, chat, &who);
        }
        self.emit(&Event::Profile(profile));
        self.photo(chat, &who);
    }

    fn group_profile(&'static self, profile: &mut Value, group: &GroupInfo) {
        profile.put("group", true);
        profile.put("name", &group.name.name);
        profile.put("about", &group.topic.topic);
        profile.put("created", group.created);
        profile.put("announce", group.announce);
        profile.put("locked", group.locked);
        if let Some(owner) = &group.owner {
            profile.put("owner", self.quote_name(&self.norm(owner).to_string()));
        }
        let mut admin = false;
        let mut members: Vec<_> = group
            .participants
            .iter()
            .map(|person| {
                let number = self.number_of(person);
                let (me, is_admin) = (self.is_mine(person), person.is_admin || person.is_super_admin);
                admin |= me && is_admin;
                let contact = self.contact(&number);
                let name = person_name(&contact, "");
                let push = if person.display_name.is_empty() { contact.push_name } else { person.display_name.clone() };
                let order = (!me, !is_admin, name.is_empty(), fold(&format!("{name}{push}")));
                let phone = if number.server == Server::User { number.user.as_str() } else { "" };
                let member = obj! {
                    "jid": number.to_string(), "name": name, "phone": phone, "admin": is_admin, "me": me, "push"?: push,
                };
                (order, member)
            })
            .collect();
        members.sort_by(|left, right| left.0.cmp(&right.0));
        profile.put("members", members.into_iter().map(|(_, member)| member).collect::<Vec<_>>());
        profile.put("admin", admin);
    }

    fn person_profile(&'static self, profile: &mut Value, chat: &str, who: &Jid) {
        let number = self.norm(who);
        let contact = self.contact(who);
        let mut verified = String::new();
        let mut push = contact.push_name.clone();
        if who.is_bot() {
            push = self.push_of(chat);
        } else {
            let (cli, person) = (self.cli.clone(), who.clone());
            match late(within(ANSWER, move || cli.user_info(&[person]))) {
                Ok(info) => {
                    for (_, info) in &info {
                        profile.put("about", self.about_of(who, &info.status));
                        verified = verified_name(info.verified_name.as_ref());
                        self.set_verified(chat, info.verified_name.as_ref());
                    }
                }
                Err(error) => log::warn!("user info: {error}"),
            }
        }
        profile.put("push", push);
        profile.put("saved", !contact.full_name.is_empty() || !contact.first_name.is_empty());
        for known in [self.business_name(&number), contact.business_name.clone()] {
            if verified.is_empty() {
                verified = known;
            }
        }
        if verified.is_empty() && who.server == Server::User {
            verified = self
                .on_whatsapp(&who.user)
                .map(|found| verified_name(found.verified_name.as_ref()))
                .unwrap_or_default();
        }
        self.set_business_name(chat, &verified);
        profile.put_some("name", person_name(&contact, &verified));
        if number.server == Server::User {
            profile.put("phone", &number.user);
        }
        profile.put("self", self.mine(&number));
        profile.put("business", &verified);
        let known = !verified.is_empty();
        let (cli, person) = (self.cli.clone(), who.clone());
        let biz = match late(within(ANSWER, move || cli.business_profile(&person))) {
            Ok(business) => business_profile(profile, &business),
            Err(error) => {
                log::warn!("business profile: {error}");
                false
            }
        };
        profile.put("biz", biz || known);
        let common: Vec<Value> = self.db.rows(
            "SELECT jid, name FROM chats WHERE jid LIKE '%@g.us' AND read_only != ?1
            AND EXISTS (SELECT 1 FROM messages WHERE chat = chats.jid AND sender = ?2) ORDER BY name",
            [self.db.read_only_stored("left"), &number.to_string()],
            |row| Ok(obj! {"jid": row.get::<_, String>(0)?, "name": row.get::<_, String>(1)?}),
        );
        profile.put("common", common);
    }

    /// The newer text status, if it has not run out, else the older about.
    fn about_of(&'static self, who: &Jid, older: &str) -> String {
        let (cli, person) = (self.cli.clone(), who.clone());
        match late(within(ANSWER, move || cli.text_status(&person))) {
            Ok(Some(status)) if !status.text.is_empty() => {
                let ends = status
                    .duration
                    .filter(|secs| *secs > 0 && status.updated_at > 0)
                    .map(|secs| status.updated_at.saturating_add(secs));
                if ends.is_none_or(|ends| now() <= ends) { status.text } else { older.to_owned() }
            }
            Err(error) => {
                log::warn!("text status: {error}");
                older.to_owned()
            }
            _ => older.to_owned(),
        }
    }

    pub fn on_whatsapp(&'static self, number: &str) -> Result<IsOnWhatsApp, String> {
        let (cli, phone) = (self.cli.clone(), format!("+{number}"));
        let found = late(within(Duration::from_secs(10), move || cli.is_on_whatsapp(&[&phone])))?;
        found.into_iter().next().ok_or_else(|| "no answer about the number".to_owned())
    }

    /// The chat of a number that WhatsApp knows: by the number, also when it answers with the hidden id.
    pub fn chat_of(&'static self, found: &IsOnWhatsApp) -> Option<Jid> {
        self.merge(found.jid.iter());
        found.phone_number.as_ref().map(Jid::to_non_ad).or_else(|| found.jid.as_ref().map(|jid| self.norm(jid)))
    }

    // ---- the own profile

    fn profile_set(&'static self, what: &str, text: &str, error: &str) {
        if !error.is_empty() {
            log::warn!("set_{what}: {error}");
        }
        self.emit(&Event::ProfileSet { what, text, error });
    }

    pub fn set_name(&'static self, text: &str) {
        let name = text.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME {
            return self.profile_set("name", "", "invalid name");
        }
        if self.profile.can.keep_business_name && !self.cli.store.device().business_name.is_empty() {
            return self.profile_set("name", "", "business name");
        }
        if let Err(error) = self.send_state(&Patch::push_name(name)) {
            return self.profile_set("name", "", &error);
        }
        if self.cli.store.device().push_name != name
            && let Err(error) = self.cli.store.update_device(|device| device.push_name = name.to_owned())
        {
            log::warn!("set_name: {error}");
        }
        self.emit(&Event::Me(self.account()));
        self.profile_set("name", name, "");
    }

    pub fn set_about(&'static self, text: &str) {
        let about = text.trim();
        if about.is_empty() || about.chars().count() > MAX_ABOUT {
            return self.profile_set("about", "", "invalid about");
        }
        if let Err(error) = self.cli.set_about(about) {
            return self.profile_set("about", "", &error.to_string());
        }
        let kept = self.me().and_then(|me| self.cli.text_status(&me).ok().flatten());
        let saved = kept.is_none_or(|status| status.text == about);
        self.profile_set("about", if saved { about } else { "" }, if saved { "" } else { "not saved" });
    }

    /// Without a path, the photo goes away.
    pub fn set_photo(&'static self, path: &str) {
        let photo = if path.is_empty() {
            None
        } else {
            let photo = if self.profile.can.ready_photos {
                let photo = std::fs::read(path).ok();
                let _ = std::fs::remove_file(path);
                photo
            } else {
                square_photo(path)
            };
            let Some(photo) = photo.filter(|photo| AVATAR.check(photo).is_some()) else {
                return self.profile_set("photo", "", "invalid image");
            };
            Some(photo)
        };
        if let Err(error) = self.cli.set_picture(None, photo.as_deref()) {
            return self.profile_set("photo", "", &error.to_string());
        }
        self.profile_set("photo", if photo.is_some() { "set" } else { "removed" }, "");
        if let Some(me) = self.me() {
            self.want_avatar(me.to_string(), true);
            self.photo(&me.to_string(), &me);
        }
    }

    // ---- lists and search

    /// The saved contacts with a number, by name.
    pub fn saved_contacts(&'static self) -> Vec<Contact> {
        if !self.stored() {
            return Vec::new();
        }
        let contacts = self.cli.store.with(|db| db.contacts()).unwrap_or_default();
        let mut seen = HashSet::new();
        let mut list: Vec<Contact> = contacts
            .into_iter()
            .filter_map(|(person, contact)| {
                let number = self.norm(&person);
                let name = person_name(&contact, "");
                let good = number.server == Server::User
                    && !name.is_empty()
                    && !self.mine(&number)
                    && seen.insert(number.user.clone());
                good.then(|| Contact { jid: number.to_string(), name, phone: number.user, push: contact.push_name })
            })
            .collect();
        list.sort_by_cached_key(|contact| fold(&contact.name));
        list
    }

    pub fn contact_list(&'static self) {
        let contacts: Vec<Value> = self
            .saved_contacts()
            .iter()
            .map(|contact| obj! {"jid": &contact.jid, "name": &contact.name, "phone": &contact.phone, "push": &contact.push})
            .collect();
        self.emit(&Event::Plain("contacts", obj! {"contacts": contacts}));
    }

    pub fn search(&'static self, text: &str, chat: &str) {
        const SHOWN: &str =
            "{text} LIKE ? ESCAPE '\\' AND messages.kind NOT IN ('revoked', 'system') ORDER BY ts DESC LIMIT ?";
        let query = text.trim();
        let (mut contacts, mut number, mut msgs) = (Vec::new(), Value::Null, Vec::new());
        if query.is_empty() {
        } else if !chat.is_empty() {
            msgs = self.query(&format!("WHERE chat = ? AND {SHOWN}"), params![chat, like(query), 200]);
        } else {
            let (wanted, typed) = (fold(query), digits(query));
            let chats: HashSet<String> =
                self.db.rows("SELECT jid FROM chats", [], |row| row.get(0)).into_iter().collect();
            contacts = self
                .saved_contacts()
                .iter()
                .filter(|contact| !chats.contains(&contact.jid))
                .filter(|contact| {
                    fold(&contact.name).contains(&wanted) || (typed.len() >= 3 && contact.phone.contains(&typed))
                })
                .take(30)
                .map(|contact| obj! {"jid": &contact.jid, "name": &contact.name, "phone": &contact.phone})
                .collect();
            msgs = self.query(&format!("WHERE {SHOWN}"), params![like(query), self.profile.search_limit]);
            let own = self.own_number();
            let shortest = Some(national_length(&own)).filter(|length| *length > 0).map_or(10, |length| length.min(10));
            if looks_like_phone(query) && (shortest..=15).contains(&typed.len()) && self.cli.is_connected() {
                let phone = full_number(query, &own);
                match self.on_whatsapp(&phone) {
                    Ok(found) => {
                        let chat = self.chat_of(&found).unwrap_or_else(|| Jid::new(phone.as_str(), Server::User));
                        number = obj! {"jid": chat.to_string(), "phone": phone, "exists": found.is_in};
                    }
                    Err(error) => log::warn!("search: {error}"),
                }
            }
        }
        self.emit(&Event::Search { query, chat, contacts, msgs: &msgs, number });
    }

    pub fn media_list(&'static self, chat: &str, kind: &str) {
        let filter = match kind {
            "docs" => "messages.kind = 'document' ORDER BY ts DESC LIMIT 300",
            "links" => {
                "messages.kind = 'text' AND ({text} LIKE '%http://%' OR {text} LIKE '%https://%' OR {text} LIKE '%www.%')
                ORDER BY ts DESC LIMIT 300"
            }
            _ => "messages.kind IN ('image', 'video', 'gif') ORDER BY ts DESC LIMIT 400",
        };
        let msgs = self.query(&format!("WHERE chat = ? AND {filter}"), [chat]);
        self.emit(&Event::List { t: "media_list", chat, kind, msgs: &msgs });
    }

    pub fn starred(&'static self, chat: &str) {
        let msgs = self.query("WHERE starred = 1 AND (?1 = '' OR chat = ?1) ORDER BY ts DESC LIMIT 300", [chat]);
        self.emit(&Event::List { t: "starred", chat, kind: "", msgs: &msgs });
    }

    pub fn history(&'static self, cmd: &Cmd) {
        let limit = if cmd.limit > 0 { cmd.limit.min(5000) } else { self.profile.history_page };
        let mut msgs = self.query(
            "WHERE chat = ?1 AND (?2 <= 0 OR ts < ?2 OR (ts = ?2 AND id < ?3)) ORDER BY ts DESC, id DESC LIMIT ?4",
            params![cmd.chat, cmd.before, cmd.before_id, limit + 1],
        );
        let more = msgs.len() as i64 > limit;
        msgs.truncate(limit as usize);
        msgs.reverse();
        self.emit(&Event::History { chat: &cmd.chat, msgs: &msgs, more, page: cmd.before > 0 });
        let chat = cmd.chat.clone();
        self.work.offer(move || self.level_once(chat));
    }

    /// The newest messages of the others that wait, oldest first.
    pub fn unread(&'static self, chat: &str, limit: i64) {
        let waiting =
            self.db.one("SELECT unread FROM chats WHERE jid = ?", [chat], |row| row.get::<_, i64>(0)).unwrap_or(0);
        let count = waiting.min(limit);
        let mut msgs = if count > 0 {
            self.query(
                "WHERE chat = ? AND from_me = 0 AND NOT (messages.kind = 'call' AND instr(x, '\"outcome\":\"missed\"') = 0) ORDER BY ts DESC LIMIT ?",
                params![chat, count],
            )
        } else {
            Vec::new()
        };
        msgs.reverse();
        self.emit(&Event::Unread { chat, msgs: &msgs });
    }

    pub fn msg_info(&'static self, chat: &str, id: &str) {
        let receipts: Vec<Value> = self
            .db
            .rows(
                "SELECT user, delivered, read, played FROM receipts WHERE chat = ? AND id = ? ORDER BY played DESC, read DESC, delivered DESC",
                [chat, id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?, row.get::<_, i64>(3)?)),
            )
            .iter()
            .map(|(person, delivered, read, played)| {
                obj! {"jid": person, "name": self.quote_name(person), "delivered": *delivered, "read": *read, "played": *played}
            })
            .collect();
        let mut info = obj! {"chat": chat, "id": id, "receipts": receipts};
        if let Some(others) = jid(chat).filter(Jid::is_group).and_then(|group| self.others_in(&group)) {
            info.put("others", others);
        }
        self.emit(&Event::Plain("msg_info", info));
    }
}

fn square_photo(path: &str) -> Option<Vec<u8>> {
    let format = picture::file_header(Path::new(path))
        .filter(|size| u64::from(size.width) * u64::from(size.height) <= 64_000_000)?
        .format;
    let input = format!("{}:{path}[0]", format.name());
    let args = [
        "-auto-orient",
        "-resize",
        "640x640^",
        "-gravity",
        "center",
        "-extent",
        "640x640",
        "-strip",
        "-quality",
        "90",
        "jpg:-",
    ];
    let args: Vec<&str> = std::iter::once(input.as_str()).chain(args).collect();
    process::run("magick", &args, None, 4 << 20, Duration::from_secs(60)).ok()
}

/// `false` when there is nothing in it, as for a person.
fn business_profile(profile: &mut Value, business: &BusinessProfile) -> bool {
    const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
    let hours: Vec<Value> = business
        .hours
        .iter()
        .filter_map(|hours| {
            let day = DAYS.iter().position(|day| *day == hours.day_of_week)? as i64;
            let minutes = |text: &str| text.parse::<i64>().unwrap_or(0);
            Some(obj! {"day": day, "mode": &hours.mode, "open": minutes(&hours.open_time), "close": minutes(&hours.close_time)})
        })
        .collect();
    let category = business.categories.iter().map(|(_, name)| name.as_str()).collect::<Vec<_>>().join(", ");
    let number = |text: &str| text.trim().parse::<f64>().ok().filter(|number| number.is_finite()).unwrap_or(0.0);
    let (lat, lon) = (number(&business.latitude), number(&business.longitude));
    let texts = [&business.description, &business.address, &business.email, &category];
    let found = texts.iter().any(|text| !text.is_empty())
        || !business.websites.is_empty()
        || !hours.is_empty()
        || lat != 0.0
        || lon != 0.0;
    if found && (!business.address.is_empty() || lat != 0.0 || lon != 0.0) {
        let place = if lat != 0.0 || lon != 0.0 { format!("{lat:.6},{lon:.6}") } else { business.address.clone() };
        profile.put("maps", format!("https://www.google.com/maps/search/?api=1&query={}", encoded(&place)));
    }
    profile.put("description", &business.description);
    profile.put("address", &business.address);
    profile.put("email", &business.email);
    profile.put("category", category);
    profile.put("website", business.websites.iter().map(String::as_str).collect::<Vec<_>>());
    profile.put("hours", hours);
    if let Some(offset) = zone_offset(&business.hours_time_zone, now()) {
        profile.put("tz", offset);
    }
    found
}
