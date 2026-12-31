//! One person, one chat: a chat under a hidden id joins that of the number, when the number is known.

use crate::{Jid, Server};

use crate::bridge::engine::Bridge;
use crate::bridge::event::Event;
use crate::bridge::files;
use crate::bridge::names::jid;
use crate::bridge::out::lock;

const STEPS: &str = "UPDATE OR IGNORE chats SET jid = ?2 WHERE jid = ?1;
UPDATE chats AS t SET name = CASE WHEN t.name = '' THEN f.name ELSE t.name END, last_ts = max(t.last_ts, f.last_ts),
    unread = t.unread + f.unread, marked = max(t.marked, f.marked), pinned = max(t.pinned, f.pinned), archived = min(t.archived, f.archived),
    mute_until = CASE WHEN t.mute_until = 0 THEN f.mute_until ELSE t.mute_until END,
    wa_jid = CASE WHEN t.wa_jid = '' THEN f.wa_jid ELSE t.wa_jid END,
    fav_id = CASE WHEN t.favorite = 0 THEN f.fav_id ELSE t.fav_id END,
    favorite = CASE WHEN t.favorite = 0 THEN f.favorite ELSE t.favorite END, cleared = max(t.cleared, f.cleared),
    verified = CASE WHEN t.verified = '' THEN f.verified ELSE t.verified END,
    biz_name = CASE WHEN t.biz_name = '' THEN f.biz_name ELSE t.biz_name END
    FROM chats AS f WHERE t.jid = ?2 AND f.jid = ?1;
DELETE FROM chats WHERE jid = ?1;
UPDATE chats SET wa_jid = ?1 WHERE jid = ?2 AND wa_jid = '';
UPDATE messages SET sender = ?2 WHERE chat = ?1 AND sender = ?1;
UPDATE messages SET quote_from = ?2 WHERE chat = ?1 AND quote_from = ?1;
UPDATE OR IGNORE reactions SET sender = ?2 WHERE chat = ?1 AND sender = ?1;
UPDATE OR IGNORE votes SET voter = ?2 WHERE chat = ?1 AND voter = ?1;
UPDATE OR IGNORE receipts SET user = ?2 WHERE chat = ?1 AND user = ?1";

impl Bridge {
    pub fn merge_all(&'static self) {
        let chats: Vec<Jid> = self
            .db
            .rows("SELECT jid FROM chats WHERE jid LIKE '%@lid'", [], |row| row.get::<_, String>(0))
            .iter()
            .filter_map(|chat| jid(chat))
            .collect();
        self.merge(chats.iter());
    }

    pub fn merge<'a>(&'static self, people: impl Iterator<Item = &'a Jid>) {
        for person in people.filter(|person| person.server == Server::Lid) {
            let from = person.to_non_ad().to_string();
            if !self.db.exists("SELECT 1 FROM chats WHERE jid = ?", [&from]) {
                continue;
            }
            let into = self.norm(person).to_string();
            if into == from {
                continue;
            }
            match self.merge_chat(&from, &into) {
                Ok(()) => self.emit(&Event::Merged { from: &from, into: &into }),
                Err(error) => log::error!("merge: {error}"),
            }
        }
    }

    fn merge_chat(&'static self, from: &str, into: &str) -> crate::bridge::storage::Result<()> {
        let _message = lock(&self.message_mu);
        let _media = lock(&self.media_mu);
        let (old, new) = (format!("{}_", files::jid_name(from)), format!("{}_", files::jid_name(into)));
        let (seconds, since) = self.disappearing(from);
        self.db.transaction(|db| {
            for step in STEPS.split(';') {
                let mut step = db.prepare(step)?;
                if step.parameter_count() == 1 { step.execute([from])? } else { step.execute([from, into])? };
            }
            for table in self.db.tables() {
                db.execute(&format!("UPDATE OR IGNORE {table} SET chat = ? WHERE chat = ?"), [into, from])?;
                db.execute(&format!("DELETE FROM {table} WHERE chat = ?"), [from])?;
            }
            for column in ["x", "quote_thumb"] {
                db.execute(
                    &format!("UPDATE messages SET {column} = replace({column}, ?1, ?2) WHERE chat = ?3 AND instr({column}, ?1)"),
                    [&format!("/media/{old}"), &format!("/media/{new}"), into],
                )?;
            }
            db.execute("DELETE FROM meta WHERE k = ?", [format!("disappearing:{from}")]).map(drop)
        })?;
        self.set_disappearing(into, seconds, since);
        for entry in std::fs::read_dir(self.media_dir()).into_iter().flatten().flatten() {
            if let Some(rest) = entry.file_name().to_str().and_then(|name| name.strip_prefix(old.as_str())) {
                let _ = std::fs::rename(entry.path(), self.media_dir().join(format!("{new}{rest}")));
            }
        }
        self.touch_chats();
        Ok(())
    }
}
