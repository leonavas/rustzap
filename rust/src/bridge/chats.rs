//! The chat list: what changed since the last time it was sent.

use std::collections::HashMap;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use crate::types::ContactInfo;
use crate::{Jid, Server};

use crate::bridge::engine::Bridge;
use crate::bridge::event::Event;
use crate::bridge::json::Value;
use crate::bridge::model::{Chat, Last, part_of};
use crate::bridge::names::{Seen, cut, jid, person_name, with_mentions};
use crate::bridge::out::lock;
use crate::bridge::storage::By;
use crate::bridge::time::now;

#[derive(Default)]
pub struct ChatList {
    state: Mutex<State>,
    changed: Condvar,
    sending: Mutex<HashMap<String, u64>>,
}

#[derive(Default)]
struct State {
    dirty: bool,
    full: bool,
    paused: bool,
}

fn fingerprint(chat: &Chat) -> u64 {
    use std::hash::{DefaultHasher, Hash as _, Hasher as _};
    let mut hasher = DefaultHasher::new();
    let numbers = [
        chat.ts,
        chat.unread,
        chat.pin,
        chat.mute,
        chat.favorite,
        chat.marked.into(),
        chat.archived.into(),
        chat.verified.into(),
    ];
    (&chat.name, chat.kind, numbers, &chat.read_only).hash(&mut hasher);
    if let Some(last) = &chat.last {
        (
            &last.id,
            last.expires_at,
            last.from_me,
            last.status,
            &last.kind,
            &last.text,
            &last.who,
            last.seconds,
            &last.file,
        )
            .hash(&mut hasher);
        (last.edited, last.deleted.text(), last.x.to_string()).hash(&mut hasher);
    }
    hasher.finish()
}

struct Row {
    jid: String,
    group_name: String,
    ts: i64,
    unread: i64,
    marked: bool,
    pin: i64,
    archived: bool,
    mute: i64,
    read_only: String,
    favorite: i64,
    level: String,
    business: String,
    id: String,
    expires: i64,
    kind: String,
    text: String,
    x: String,
    from_me: bool,
    status: i64,
    sender: String,
    push: String,
    seconds: u32,
    part: Option<Vec<u8>>,
    edited: bool,
    deleted: By,
}

impl Bridge {
    pub fn touch_chats(&'static self) {
        lock(&self.list.state).dirty = true;
        self.list.changed.notify_one();
    }

    pub fn send_all_chats(&'static self) {
        lock(&self.list.state).full = true;
        self.touch_chats();
    }

    /// While an old history waits for the phone to link again, the app must not show it.
    pub fn pause_chats(&'static self, paused: bool) {
        lock(&self.list.state).paused = paused;
        self.send_all_chats();
    }

    pub fn chat_loop(&'static self) {
        loop {
            let mut state = lock(&self.list.state);
            while !state.dirty || state.paused {
                state = self.list.changed.wait(state).unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            drop(state);
            // One event for a message and its count.
            std::thread::sleep(Duration::from_millis(20));
            self.flush();
            std::thread::sleep(Duration::from_millis(280));
        }
    }

    pub fn flush(&'static self) {
        let mut sent = lock(&self.list.sending);
        let full = {
            let mut state = lock(&self.list.state);
            if state.paused {
                return;
            }
            state.dirty = false;
            std::mem::take(&mut state.full)
        };
        if full {
            sent.clear();
        }
        let list = self.chat_rows();
        let mut changed = Vec::new();
        let mut now_sent = HashMap::with_capacity(list.len());
        for (index, chat) in list.iter().enumerate() {
            let print = fingerprint(chat);
            if sent.remove(&chat.jid) != Some(print) {
                changed.push(index);
            }
            now_sent.insert(chat.jid.clone(), print);
        }
        let gone: Vec<String> = sent.drain().map(|(jid, _)| jid).collect();
        *sent = now_sent;
        if full || !changed.is_empty() || !gone.is_empty() {
            self.emit(&Event::Chats { full, all: &list, changed: &changed, gone });
        }
    }

    pub fn chat_rows(&'static self) -> Vec<Chat> {
        let rows = self.db.rows(
            "SELECT c.jid, c.name, COALESCE(m.ts, c.last_ts), c.unread, c.marked, c.pinned, c.archived, c.mute_until, c.read_only, c.favorite,
                c.verified, c.biz_name, COALESCE(m.id, ''), COALESCE(m.expires_at, 0), COALESCE(m.kind, ''), COALESCE(substr(m.{text}, 1, 1200), ''),
                COALESCE(m.x, ''), COALESCE(m.from_me, 0),
                COALESCE(m.status, 0), COALESCE(m.sender, ''), COALESCE(m.push_name, ''), COALESCE(md.seconds, 0),
                CASE WHEN m.kind = 'document' THEN md.proto END, COALESCE(m.edited, 0),
                COALESCE(CASE WHEN m.kind = 'revoked' AND m.deleted = 0 THEN 1 + m.from_me ELSE m.deleted END, 0)
                FROM chats c
                LEFT JOIN messages m ON m.rowid = (SELECT rowid FROM messages WHERE chat = c.jid AND {live} ORDER BY ts DESC LIMIT 1)
                LEFT JOIN media md ON md.chat = m.chat AND md.id = m.id
                WHERE m.rowid IS NOT NULL OR c.cleared > 0",
            [],
            |row| {
                Ok(Row {
                    jid: row.get(0)?,
                    group_name: row.get(1)?,
                    ts: row.get(2)?,
                    unread: row.get(3)?,
                    marked: row.get(4)?,
                    pin: row.get(5)?,
                    archived: row.get(6)?,
                    mute: row.get(7)?,
                    read_only: row.get(8)?,
                    favorite: row.get(9)?,
                    level: row.get(10)?,
                    business: row.get(11)?,
                    id: row.get(12)?,
                    expires: row.get(13)?,
                    kind: row.get(14)?,
                    text: row.get(15)?,
                    x: row.get(16)?,
                    from_me: row.get(17)?,
                    status: row.get(18)?,
                    sender: row.get(19)?,
                    push: row.get(20)?,
                    seconds: row.get(21)?,
                    part: row.get(22)?,
                    edited: row.get(23)?,
                    deleted: By::from(row.get::<_, i64>(24)?),
                })
            },
        );
        let contacts: HashMap<Jid, ContactInfo> =
            self.cli.store.with(|db| db.contacts()).map(|contacts| contacts.into_iter().collect()).unwrap_or_default();
        let me = self.me();
        let mut seen = Seen::default();
        let mut list: Vec<Chat> = rows
            .into_iter()
            .filter_map(|row| {
                let id = jid(&row.jid)?;
                let official = id == Jid::psa();
                let (kind, name) = if id.is_group() {
                    ("group", row.group_name)
                } else if official {
                    ("official", "WhatsApp".to_owned())
                } else if me.as_ref().is_some_and(|me| me.user == id.user) {
                    ("self", String::new())
                } else {
                    let name =
                        contacts.get(&id).map(|contact| person_name(contact, "")).filter(|name| !name.is_empty());
                    let name = name.unwrap_or_else(|| person_name(&self.contact(&id), &row.business));
                    let name = if name.is_empty() { row.group_name } else { name };
                    ("user", if name.is_empty() && id.is_bot() { self.push_of(&row.jid) } else { name })
                };
                let last = (!row.id.is_empty()).then(|| {
                    let mentions = self.mentions(&row.text, &mut seen);
                    let text = with_mentions(&row.text, &mentions);
                    let file = part_of(row.part.as_deref())
                        .and_then(|part| part.document_message?.file_name)
                        .unwrap_or_default();
                    let who = if kind == "group" && !row.from_me && !row.sender.is_empty() {
                        self.sender_name_seen(&row.sender, &row.push, &mut seen)
                    } else {
                        String::new()
                    };
                    Last {
                        expires_at: row.expires,
                        id: row.id,
                        from_me: row.from_me,
                        status: row.status,
                        kind: row.kind,
                        text: cut(&text, 300).to_owned(),
                        who,
                        seconds: row.seconds,
                        file,
                        edited: row.edited,
                        deleted: row.deleted,
                        x: Value::parse(&row.x).unwrap_or_default(),
                    }
                });
                Some(Chat {
                    jid: row.jid,
                    name,
                    kind,
                    phone: if id.server == Server::User { id.user } else { String::new() },
                    ts: row.ts,
                    unread: row.unread,
                    marked: row.marked,
                    pin: row.pin,
                    archived: row.archived,
                    mute: if row.mute > 0 && row.mute < now() { 0 } else { row.mute },
                    favorite: row.favorite,
                    read_only: self.db.read_only_code(row.read_only),
                    verified: official || row.level == "high",
                    last,
                })
            })
            .collect();
        list.sort_by_key(|chat| (std::cmp::Reverse(chat.pin), std::cmp::Reverse(chat.ts)));
        list
    }
}
