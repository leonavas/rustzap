//! What the engine tells the app, before a dialect words it.

use crate::bridge::json::Value;
use crate::bridge::model::{Chat, Msg};
use crate::bridge::storage::By;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    Starting,
    Connecting,
    Pairing,
    QrTimeout,
    Paired,
    Ready,
    Offline,
    Replaced,
    LoggedOut,
}

pub enum File<'a> {
    Here(&'a str),
    Failed(&'static str),
    /// A download that nobody clicked was not made.
    Skipped,
}

pub enum Event<'a> {
    State(State, Account),
    /// `until` in Unix seconds, 0 when it is not known.
    Refused {
        why: &'static str,
        until: i64,
    },
    /// The name of the account changed.
    Me(Account),
    Qr {
        code: &'a str,
        timeout: f64,
    },
    PairCode {
        code: &'a str,
        phone: &'a str,
    },
    Sync {
        progress: u32,
        kind: &'a str,
    },
    OfflineSync {
        total: i64,
        done: bool,
    },
    Chats {
        full: bool,
        all: &'a [Chat],
        changed: &'a [usize],
        gone: Vec<String>,
    },
    History {
        chat: &'a str,
        msgs: &'a [Msg],
        more: bool,
        page: bool,
    },
    Unread {
        chat: &'a str,
        msgs: &'a [Msg],
    },
    Message {
        msg: &'a Msg,
        new: bool,
    },
    Status {
        chat: &'a str,
        ids: &'a [String],
        status: i64,
    },
    Removed {
        chat: &'a str,
        ids: &'a [String],
        expired: bool,
        deleted: By,
    },
    Cleared {
        chat: &'a str,
        deleted: bool,
    },
    /// Read on another device.
    Read {
        chat: &'a str,
    },
    Merged {
        from: &'a str,
        into: &'a str,
    },
    Refresh {
        chat: &'a str,
        older: bool,
    },
    Typing {
        chat: &'a str,
        jid: &'a str,
        who: &'a str,
        state: &'a str,
    },
    Avatar {
        jid: &'a str,
        path: &'a str,
        changed: bool,
    },
    Photo {
        chat: &'a str,
        path: &'a str,
        failed: bool,
    },
    /// `name`, `about` or `photo` of the account.
    ProfileSet {
        what: &'a str,
        text: &'a str,
        error: &'a str,
    },
    Profile(Value),
    Media {
        chat: &'a str,
        id: &'a str,
        file: File<'a>,
    },
    Thumb {
        chat: &'a str,
        id: &'a str,
        path: &'a str,
    },
    Search {
        query: &'a str,
        chat: &'a str,
        contacts: Vec<Value>,
        msgs: &'a [Msg],
        number: Value,
    },
    /// Messages with a header: the starred ones, or the media of a chat.
    List {
        t: &'static str,
        chat: &'a str,
        kind: &'a str,
        msgs: &'a [Msg],
    },
    Error {
        code: &'a str,
        text: &'a str,
        fatal: bool,
    },
    /// The same words in every dialect that has it.
    Plain(&'static str, Value),
}

#[derive(Default, Clone)]
pub struct Account {
    pub jid: String,
    pub phone: String,
    pub name: String,
    pub lid: String,
    pub business: String,
}
