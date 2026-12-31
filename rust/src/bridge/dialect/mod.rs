//! How commands and events look on the wire.

mod plain;
mod rich;
pub mod text;

pub use plain::label;

use crate::bridge::event::Event;
use crate::bridge::json::Value;
use crate::bridge::model::{Msg, Said};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// Codes and kinds: the app words them.
    Rich,
    /// Texts in the user's language.
    Plain,
}

#[derive(Default, Clone)]
pub struct Cmd {
    pub c: String,
    pub chat: String,
    pub id: String,
    pub ids: Vec<String>,
    pub to: Vec<String>,
    pub options: Vec<String>,
    pub text: String,
    pub path: String,
    pub name: String,
    pub caption: String,
    pub kind: String,
    pub action: String,
    pub state: String,
    pub phone: String,
    pub from: String,
    pub reply: String,
    pub before_id: String,
    pub title: String,
    pub app: String,
    pub icon: String,
    pub exec: String,
    pub ask: String,
    pub act: String,
    pub limit: i64,
    pub secs: i64,
    pub before: i64,
    pub pos: f64,
    pub speed: f64,
    pub auto: bool,
    pub temp: bool,
    pub quiet: bool,
    pub everyone: bool,
    pub check: bool,
    pub preview: Value,
}

const PLAIN_COMMANDS: &[&str] = &[
    "chats",
    "history",
    "unread",
    "send",
    "react",
    "vote",
    "edit",
    "delete_msgs",
    "send_file",
    "read",
    "chat_action",
    "search",
    "profile",
    "set_name",
    "set_about",
    "set_photo",
    "avatar",
    "sticker_fav",
    "forward",
    "msg_info",
    "members",
    "chat_subs",
    "download",
    "logout",
];

impl Dialect {
    /// `None` for what is no command: a field of the wrong type drops the whole line.
    pub fn parse(self, line: &str, quiet: bool) -> Option<Cmd> {
        let Value::Obj(fields) = Value::parse(line)? else { return None };
        let mut cmd = Cmd { quiet, ..Cmd::default() };
        for (key, value) in fields {
            if value == Value::Null {
                continue;
            }
            let texts = [
                ("c", &mut cmd.c),
                ("chat", &mut cmd.chat),
                ("id", &mut cmd.id),
                ("text", &mut cmd.text),
                ("path", &mut cmd.path),
                ("name", &mut cmd.name),
                ("caption", &mut cmd.caption),
                ("kind", &mut cmd.kind),
                ("action", &mut cmd.action),
                ("state", &mut cmd.state),
                ("phone", &mut cmd.phone),
                ("from", &mut cmd.from),
                ("reply", &mut cmd.reply),
                ("before_id", &mut cmd.before_id),
                ("title", &mut cmd.title),
                ("app", &mut cmd.app),
                ("icon", &mut cmd.icon),
                ("exec", &mut cmd.exec),
                ("ask", &mut cmd.ask),
                ("do", &mut cmd.act),
            ];
            if let Some((_, field)) = texts.into_iter().find(|(name, _)| *name == key) {
                let Value::Str(text) = value else { return None };
                *field = text;
                continue;
            }
            match (key.as_ref(), value) {
                ("ids", Value::Arr(items)) => cmd.ids = strings(items)?,
                ("to", Value::Arr(items)) => cmd.to = strings(items)?,
                ("options", Value::Arr(items)) => cmd.options = strings(items)?,
                ("limit", Value::Int(number)) => cmd.limit = number,
                ("secs", Value::Int(number)) => cmd.secs = number,
                ("before", Value::Int(number)) => cmd.before = number,
                ("pos", Value::Int(number)) => cmd.pos = number as f64,
                ("pos", Value::Float(number)) => cmd.pos = number,
                ("speed", Value::Int(number)) => cmd.speed = number as f64,
                ("speed", Value::Float(number)) => cmd.speed = number,
                ("auto", Value::Bool(value)) => cmd.auto = value,
                ("temp", Value::Bool(value)) => cmd.temp = value,
                ("quiet", Value::Bool(value)) => cmd.quiet = value,
                ("everyone", Value::Bool(value)) => cmd.everyone = value,
                ("check", Value::Bool(value)) => cmd.check = value,
                ("preview", value @ Value::Obj(_)) => cmd.preview = value,
                (
                    "ids" | "to" | "options" | "limit" | "secs" | "before" | "pos" | "speed" | "auto" | "temp"
                    | "quiet" | "everyone" | "check" | "preview",
                    _,
                ) => return None,
                _ => {}
            }
        }
        (self == Self::Rich || PLAIN_COMMANDS.contains(&cmd.c.as_str())).then_some(cmd)
    }

    pub fn write(self, event: &Event<'_>, me: &str) -> Option<Value> {
        match self {
            Self::Rich => rich::write(event),
            Self::Plain => plain::write(event, me),
        }
    }

    /// The plain quote keeps what the quoted message was in its text.
    pub fn quote(self, said: &Said<'_>) -> (String, String) {
        match self {
            Self::Rich => (said.kind.to_owned(), said.text.to_owned()),
            Self::Plain => ("text".to_owned(), plain::label(said)),
        }
    }

    /// Kinds that the dialect has no words for are not stored either.
    pub fn shows(self, kind: &str, msg: &Msg) -> bool {
        self == Self::Rich || plain::shows(kind, msg)
    }
}

fn strings(items: Vec<Value>) -> Option<Vec<String>> {
    items.into_iter().map(|item| if let Value::Str(text) = item { Some(text) } else { None }).collect()
}
