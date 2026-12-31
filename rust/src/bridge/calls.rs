//! Calls: heard live, from a message, or from the phone's log. One call is one row.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::info::{Call as Heard, CallKind};
use crate::proto::e2e::{CallLogMessage, CallLogMessageCallOutcome as Outcome, CallLogMessageCallType};
use crate::proto::sync_action::{CallLogRecord, CallLogRecordCallResult as Result_, CallLogRecordCallType};
use crate::types::CallMeta;
use crate::{Jid, Server};
use rusqlite::params;

use crate::bridge::engine::Bridge;
use crate::bridge::event::Event;
use crate::bridge::json::Value;
use crate::bridge::json::obj;
use crate::bridge::model::Msg;
use crate::bridge::names::{jid, skip};
use crate::bridge::out::lock;
use crate::bridge::storage::{Conflict, Row};

#[derive(Clone, Default)]
pub struct Call {
    pub video: bool,
    pub group: bool,
    pub outcome: String,
    pub secs: i64,
    pub id: String,
    /// From the phone's log, not only heard here.
    pub phone: bool,
}

impl From<&Call> for Value {
    fn from(call: &Call) -> Self {
        obj! {"video": call.video, "group"?: call.group, "outcome": &call.outcome, "secs"?: call.secs, "id"?: &call.id, "phone"?: call.phone}
    }
}

impl Call {
    fn stored(x: &str) -> Self {
        Value::parse(x).and_then(|x| x.get("call").map(Self::from)).unwrap_or_default()
    }
}

impl From<&Value> for Call {
    fn from(call: &Value) -> Self {
        Self {
            video: call.bool("video"),
            group: call.bool("group"),
            outcome: call.str("outcome").to_owned(),
            secs: call.int("secs"),
            id: call.str("id").to_owned(),
            phone: call.bool("phone"),
        }
    }
}

pub fn from_message(log: &CallLogMessage) -> Call {
    let outcome = match log.call_outcome.unwrap_or(0) {
        Outcome::CONNECTED => "answered",
        Outcome::ACCEPTED_ELSEWHERE => "elsewhere",
        Outcome::REJECTED => "rejected",
        Outcome::ONGOING => "ongoing",
        _ => "missed",
    };
    Call {
        video: log.is_video == Some(true),
        group: log.call_type == Some(CallLogMessageCallType::VOICE_CHAT) || log.participants.len() > 1,
        outcome: outcome.to_owned(),
        secs: log.duration_secs.unwrap_or(0),
        id: String::new(),
        phone: true,
    }
}

#[derive(Clone)]
struct Ringing {
    chat: Jid,
    sender: Jid,
    from_me: bool,
    video: bool,
    group: bool,
    start: i64,
    accepted: i64,
    rejected: bool,
}

#[derive(Default)]
pub struct Calls(Mutex<HashMap<String, Ringing>>);

const WINDOW: i64 = 90;
const MAX_RINGING: usize = 256;

impl Bridge {
    fn call_chat(&'static self, meta: &CallMeta) -> Option<(Jid, Jid, bool)> {
        let creator = meta.creator.as_ref().map(|creator| {
            let known = self.norm(creator);
            match &meta.creator_alt {
                Some(alt) if known.server == Server::Lid && alt.server == Server::User => alt.to_non_ad(),
                _ => known,
            }
        });
        let from_me = creator.as_ref().is_some_and(|creator| self.mine(creator));
        let creator = if from_me { self.me() } else { creator }?;
        if let Some(group) = &meta.group {
            return Some((group.to_non_ad(), creator, from_me));
        }
        if !from_me {
            return Some((creator.clone(), creator, false));
        }
        let to = self.norm(&meta.from);
        (!to.user.is_empty() && !self.mine(&to)).then_some((to, creator, true))
    }

    pub fn call_event(&'static self, call: &Heard) {
        let id = &call.meta.id;
        match &call.kind {
            CallKind::Offer { video } => self.call_offer(&call.meta, *video, false),
            CallKind::OfferNotice { media, kind } => self.call_offer(&call.meta, media == "video", kind == "group"),
            CallKind::Accept => {
                let ringing = lock(&self.calls.0).get_mut(id).map(|ringing| {
                    if ringing.accepted == 0 {
                        ringing.accepted = call.meta.timestamp;
                    }
                    ringing.clone()
                });
                if let Some(ringing) = ringing.filter(|ringing| !ringing.from_me) {
                    self.call_done(id, &ringing, "elsewhere", 0, false);
                }
            }
            CallKind::Reject => {
                let ringing = lock(&self.calls.0).get_mut(id).map(|ringing| {
                    ringing.rejected = true;
                    ringing.clone()
                });
                if let Some(ringing) = ringing {
                    self.call_done(id, &ringing, "rejected", 0, false);
                }
            }
            CallKind::Terminate { reason } => {
                let Some(ringing) = lock(&self.calls.0).remove(id).filter(|ringing| !ringing.rejected) else { return };
                match (ringing.accepted > 0, ringing.from_me) {
                    (true, true) => {
                        self.call_done(id, &ringing, "answered", (call.meta.timestamp - ringing.accepted).max(0), false)
                    }
                    (true, false) => {}
                    (false, true) => self.call_done(id, &ringing, "unanswered", 0, false),
                    (false, false) => self.call_done(id, &ringing, "missed", 0, reason == "timeout"),
                }
            }
            _ => {}
        }
    }

    fn call_offer(&'static self, meta: &CallMeta, video: bool, group: bool) {
        let Some((chat, sender, from_me)) =
            self.call_chat(meta).filter(|(chat, _, _)| !skip(chat) && !meta.id.is_empty())
        else {
            return;
        };
        let mut calls = lock(&self.calls.0);
        calls.retain(|_, ringing| ringing.start >= meta.timestamp - 86400);
        if calls.len() < MAX_RINGING {
            calls.entry(meta.id.clone()).or_insert(Ringing {
                chat,
                sender,
                from_me,
                video,
                group: group || meta.group.is_some(),
                start: meta.timestamp,
                accepted: 0,
                rejected: false,
            });
        }
    }

    fn call_done(&'static self, id: &str, ringing: &Ringing, outcome: &str, secs: i64, news: bool) {
        let call = Call {
            video: ringing.video,
            group: ringing.group,
            outcome: outcome.to_owned(),
            secs,
            id: id.to_owned(),
            phone: false,
        };
        let Some((msg, fresh)) =
            self.put_call(&ringing.chat, id, "", ringing.start, ringing.from_me, &ringing.sender, call)
        else {
            return;
        };
        let news = news && fresh && !msg.from_me;
        if news {
            self.count_news(&msg.chat);
        }
        self.emit(&Event::Message { msg: &msg, new: news });
    }

    pub fn call_record(&'static self, record: &CallLogRecord) -> Option<Msg> {
        let id = record.call_id.as_deref().filter(|id| !id.is_empty())?;
        let result = record.call_result.unwrap_or(0);
        if result == Result_::UPCOMING {
            return None;
        }
        let (mut ts, mut secs) = (record.start_time.unwrap_or(0), record.duration.unwrap_or(0));
        if ts > 1_000_000_000_000 {
            (ts, secs) = (ts / 1000, secs / 1000);
        }
        if ts <= 0 {
            return None;
        }
        let creator = record.call_creator_jid.as_deref().and_then(jid).map(|creator| self.norm(&creator));
        let from_me = creator.as_ref().map_or(record.is_incoming != Some(true), |creator| self.mine(creator));
        let mut others = Vec::new();
        for person in &record.participants {
            if let Some(person) = person.user_jid.as_deref().and_then(jid).filter(|person| !self.mine(person)) {
                others.push(self.norm(&person));
            }
        }
        let group = record.group_jid.as_deref().filter(|group| !group.is_empty());
        let outcome = match result {
            Result_::CONNECTED => "answered",
            Result_::ACCEPTEDELSEWHERE => "elsewhere",
            Result_::REJECTED => "rejected",
            Result_::ONGOING => "ongoing",
            _ => "missed",
        };
        let call = Call {
            video: record.is_video == Some(true),
            group: group.is_some() || others.len() > 1 || record.call_type == Some(CallLogRecordCallType::VOICE_CHAT),
            outcome: outcome.to_owned(),
            secs,
            id: id.to_owned(),
            phone: true,
        };
        let sender = creator.clone().filter(|_| !from_me).or_else(|| self.me())?;
        let chat = match group {
            Some(group) => jid(group)?.to_non_ad(),
            None if !from_me => creator?,
            None if others.len() == 1 => others.pop()?,
            None => return None,
        };
        if skip(&chat) {
            return None;
        }
        self.put_call(&chat, id, "", ts, from_me, &sender, call).map(|(msg, _)| msg)
    }

    /// The phone's word on a call stands over what was heard here. Says if the row is new.
    pub fn put_call(
        &'static self,
        chat: &Jid,
        call_id: &str,
        id: &str,
        ts: i64,
        from_me: bool,
        sender: &Jid,
        mut call: Call,
    ) -> Option<(Msg, bool)> {
        if from_me && call.outcome == "missed" {
            call.outcome = "unanswered".to_owned();
        }
        let key = if call_id.is_empty() { id } else { call_id };
        let chat = chat.to_string();
        let text = |row: &rusqlite::Row<'_>| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?));
        let known = self.db.one("SELECT id, x FROM messages WHERE chat = ? AND id = ? AND kind = 'call'", [&chat, key], text).or_else(|| {
            self.db
                .rows(
                    "SELECT id, x FROM messages WHERE chat = ?1 AND kind = 'call' AND abs(ts - ?2) <= ?3 ORDER BY abs(ts - ?2)",
                    params![chat, ts, WINDOW],
                    text,
                )
                .into_iter()
                .find(|(_, x)| call_id.is_empty() || Call::stored(x).id.is_empty())
        });
        if let Some((known, x)) = known {
            let old = Call::stored(&x);
            if !old.phone || call.phone {
                if call.secs == 0 {
                    call.secs = old.secs;
                }
                if call.id.is_empty() {
                    call.id = old.id;
                }
                call.group |= old.group;
                call.phone |= old.phone;
                self.db.exec(
                    "UPDATE messages SET x = ? WHERE chat = ? AND id = ?",
                    params![obj! {"call": &call}.to_string(), chat, known],
                );
                self.db.mirror(&chat, &known);
                self.touch_chats();
            }
            return self.load(&chat, &known).map(|msg| (msg, false));
        }
        let cleared: i64 =
            self.db.one("SELECT cleared FROM chats WHERE jid = ?", [&chat], |row| row.get(0)).unwrap_or(0);
        if cleared > 0 && ts <= cleared {
            return None;
        }
        let row = Row {
            chat: &chat,
            id: key,
            sender: &sender.to_string(),
            from_me,
            ts,
            kind: "call",
            x: &obj! {"call": &call}.to_string(),
            status: 3,
            ..Row::default()
        };
        self.db.put(&row, Conflict::Keep).ok()?;
        self.bump_chat(&chat, ts);
        self.touch_chats();
        self.load(&chat, key).map(|msg| (msg, true))
    }

    pub fn bump_chat(&'static self, chat: &str, ts: i64) {
        self.db.exec(
            "INSERT INTO chats (jid, last_ts) VALUES (?, ?) ON CONFLICT (jid) DO UPDATE SET last_ts = max(last_ts, excluded.last_ts), cleared = 0",
            params![chat, ts],
        );
    }
}
