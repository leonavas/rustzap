// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::fmt;
use std::str::FromStr;

use super::BinaryError;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Server {
    /// Phone number users, `s.whatsapp.net`.
    User,
    Group,
    LegacyUser,
    Broadcast,
    /// Hidden users, `lid`.
    Lid,
    Messenger,
    Interop,
    Newsletter,
    Hosted,
    HostedLid,
    Bot,
    Other(Box<str>),
}

impl Server {
    pub fn as_str(&self) -> &str {
        match self {
            Self::User => "s.whatsapp.net",
            Self::Group => "g.us",
            Self::LegacyUser => "c.us",
            Self::Broadcast => "broadcast",
            Self::Lid => "lid",
            Self::Messenger => "msgr",
            Self::Interop => "interop",
            Self::Newsletter => "newsletter",
            Self::Hosted => "hosted",
            Self::HostedLid => "hosted.lid",
            Self::Bot => "bot",
            Self::Other(name) => name,
        }
    }
}

impl From<&str> for Server {
    fn from(name: &str) -> Self {
        match name {
            "s.whatsapp.net" => Self::User,
            "g.us" => Self::Group,
            "c.us" => Self::LegacyUser,
            "broadcast" => Self::Broadcast,
            "lid" => Self::Lid,
            "msgr" => Self::Messenger,
            "interop" => Self::Interop,
            "newsletter" => Self::Newsletter,
            "hosted" => Self::Hosted,
            "hosted.lid" => Self::HostedLid,
            "bot" => Self::Bot,
            other => Self::Other(other.into()),
        }
    }
}

/// A WhatsApp address. "No JID" is `Option::None`, never an empty value.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Jid {
    pub user: String,
    pub server: Server,
    pub device: u16,
    pub agent: u8,
    pub integrator: u16,
}

/// Without the user: most logs must not have it. `Display` gives the whole address.
impl fmt::Debug for Jid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.server)?;
        if self.device > 0 { write!(f, ":{}", self.device) } else { Ok(()) }
    }
}

impl Jid {
    pub fn new(user: impl Into<String>, server: Server) -> Self {
        Self { user: user.into(), server, device: 0, agent: 0, integrator: 0 }
    }

    /// `s.whatsapp.net`, the target of most queries.
    pub fn server_jid() -> Self {
        Self::new("", Server::User)
    }

    pub fn group_server() -> Self {
        Self::new("", Server::Group)
    }

    pub fn status_broadcast() -> Self {
        Self::new("status", Server::Broadcast)
    }

    /// WhatsApp's own announcements chat.
    pub fn psa() -> Self {
        Self::new("0", Server::User)
    }

    pub(super) fn from_ad(user: String, domain: u8, device: u8) -> Self {
        let (server, agent) = match domain {
            1 => (Server::Lid, 0),
            128 => (Server::Hosted, 0),
            129 => (Server::HostedLid, 0),
            other => (Server::User, other),
        };
        Self { user, server, device: device.into(), agent, integrator: 0 }
    }

    pub fn domain(&self) -> u8 {
        match self.server {
            Server::User => 0,
            Server::Lid => 1,
            Server::Hosted => 128,
            Server::HostedLid => 129,
            _ => self.agent,
        }
    }

    pub fn with_device(&self, device: u16) -> Self {
        Self { device, ..self.clone() }
    }

    /// The account, without the device.
    pub fn to_non_ad(&self) -> Self {
        Self { device: 0, agent: 0, ..self.clone() }
    }

    /// The name half of the Signal address: `user` or `user_domain`.
    pub fn signal_user(&self) -> String {
        match self.domain() {
            0 => self.user.clone(),
            domain => format!("{}_{domain}", self.user),
        }
    }

    pub fn is_group(&self) -> bool {
        self.server == Server::Group
    }

    pub fn is_user(&self) -> bool {
        matches!(self.server, Server::User | Server::Lid)
    }

    pub fn is_broadcast_list(&self) -> bool {
        self.server == Server::Broadcast && self.user != "status"
    }

    pub fn is_bot(&self) -> bool {
        let digits = |prefix: &str, count: usize| {
            self.user
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.len() == count && rest.bytes().all(|b| b.is_ascii_digit()))
        };
        self.server == Server::Bot
            || (self.server == Server::User && self.device == 0 && (digits("1313555", 4) || digits("131655500", 2)))
    }

    /// Always `user.agent:device@server`, the form that goes into participant hashes.
    pub fn ad_string(&self) -> String {
        format!("{}.{}:{}@{}", self.user, self.agent, self.device, self.server.as_str())
    }
}

impl fmt::Display for Jid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let server = self.server.as_str();
        if self.agent > 0 {
            write!(f, "{}.{}:{}@{server}", self.user, self.agent, self.device)
        } else if self.device > 0 {
            write!(f, "{}:{}@{server}", self.user, self.device)
        } else if self.user.is_empty() {
            f.write_str(server)
        } else {
            write!(f, "{}@{server}", self.user)
        }
    }
}

impl FromStr for Jid {
    type Err = BinaryError;

    fn from_str(text: &str) -> Result<Self, BinaryError> {
        const BAD: BinaryError = BinaryError::InvalidJid;
        // Go drops what comes after a second `@` and wraps numbers that are too large.
        let number = |text: &str| text.parse::<i64>().map_err(|_| BAD);
        let mut parts = text.split('@');
        let (Some(user), Some(server)) = (parts.next(), parts.next()) else {
            return if text.is_empty() { Err(BAD) } else { Ok(Self::new("", text.into())) };
        };
        let mut jid = Self::new("", server.into());
        let (user, device) = match user.split_once('.') {
            Some((user, ad)) => {
                let (agent, device) = match ad.split_once(':') {
                    Some((agent, device)) => (agent, Some(device)),
                    None => (ad, None),
                };
                jid.agent = number(agent)? as u8;
                (user, device)
            }
            None => match user.split_once(':') {
                Some((user, device)) => (user, Some(device)),
                None => (user, None),
            },
        };
        if let Some(device) = device {
            jid.device = number(device)? as u16;
        }
        jid.user = user.to_owned();
        Ok(jid)
    }
}
