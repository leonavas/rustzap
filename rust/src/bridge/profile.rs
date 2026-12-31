//! What an app asks of the engine. A new app is a new constant here.

use crate::appstate::Collection;

use crate::bridge::dialect::Dialect;
use crate::bridge::storage::Schema;

pub struct Profile {
    pub name: &'static str,
    pub program: &'static str,
    /// Of the two arguments, the cache folder is optional: without it, it is `<user's cache>/<this>`.
    pub own_cache: Option<&'static str>,
    /// The name of the cache folder, next to the present one, before the app got its present name.
    pub old_cache: Option<&'static str>,
    pub os_name: &'static str,
    pub dialect: Dialect,
    pub schema: Schema,
    pub can: Can,
    pub deleted: Deletions,
    pub history_page: i64,
    pub search_limit: i64,
    pub max_file: u64,
    pub call_collections: &'static [Collection],
    pub player_folder: &'static str,
    pub notice_name: &'static str,
    pub notice_action: &'static str,
    /// The only folder that files are sent from, as the variable that names it.
    pub outbox: Option<&'static str>,
}

/// What the app wants of a message that was deleted for everyone. The app always gets the mark, with who deleted it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Deleted {
    /// The content stays.
    Keep,
    /// The content goes, a notice stays.
    Notice,
    /// The content goes, and the app shows nothing.
    Vanish,
}

pub struct Deletions {
    pub by_other: Deleted,
    pub by_user: Deleted,
}

const KEEP_OF_OTHERS: Deletions = Deletions { by_other: Deleted::Keep, by_user: Deleted::Vanish };
const NOTICES: Deletions = Deletions { by_other: Deleted::Notice, by_user: Deleted::Notice };

/// Each one adds behaviour that the other apps do not expect.
#[derive(Default)]
pub struct Can {
    /// Checks each command first, and answers `send_result`.
    pub admit: bool,
    pub agent: bool,
    /// Without `quiet` in the command, no read receipt.
    pub quiet_by_default: bool,
    /// Reads only up to the message that the app names.
    pub swap_read: bool,
    pub presence_at_connect: bool,
    pub played_on_play: bool,
    /// Hides the extra copy of an HD photo, and names passcodes.
    pub hide_copies: bool,
    /// Asks the phone again for messages that do not decrypt.
    pub rerequest: bool,
    /// Builds notifications with pictures and a click.
    pub rich_notices: bool,
    /// Runs `ffmpeg` over each received video.
    pub check_videos: bool,
    /// Profile photos arrive ready, as files to delete.
    pub ready_photos: bool,
    pub unarchive_on_send: bool,
    pub strict_folder: bool,
    /// Only the phone changes the name of a business account.
    pub keep_business_name: bool,
}

const RICH: Can = Can {
    admit: false,
    agent: false,
    quiet_by_default: false,
    swap_read: false,
    presence_at_connect: false,
    played_on_play: false,
    hide_copies: false,
    rerequest: true,
    rich_notices: false,
    check_videos: true,
    ready_photos: false,
    unarchive_on_send: true,
    strict_folder: false,
    keep_business_name: false,
};

const EVERY_CALL: &[Collection] = &[Collection::Regular, Collection::RegularLow, Collection::RegularHigh];

pub static PROFILES: [Profile; 3] = [
    Profile {
        name: "whatstui",
        program: "whatstui-bridge",
        own_cache: Some("whatstui"),
        old_cache: None,
        os_name: "WhatsTUI",
        dialect: Dialect::Plain,
        schema: Schema::Labels,
        can: Can {
            rerequest: false,
            check_videos: false,
            ready_photos: true,
            unarchive_on_send: false,
            strict_folder: true,
            keep_business_name: true,
            ..RICH
        },
        deleted: KEEP_OF_OTHERS,
        history_page: 300,
        search_limit: 40,
        max_file: 2 << 30,
        call_collections: EVERY_CALL,
        player_folder: "",
        notice_name: "",
        notice_action: "",
        outbox: None,
    },
    Profile {
        name: "omawhats",
        program: "omawhats-bridge",
        own_cache: None,
        old_cache: Some("whatsapp-claude"),
        os_name: "Omarchy",
        dialect: Dialect::Rich,
        schema: Schema::Kinds,
        can: Can { presence_at_connect: true, played_on_play: true, ..RICH },
        deleted: KEEP_OF_OTHERS,
        history_page: 60,
        search_limit: 60,
        max_file: 2 << 30,
        call_collections: EVERY_CALL,
        player_folder: "omawhats-mpv-",
        notice_name: "",
        notice_action: "",
        outbox: None,
    },
    Profile {
        name: "desktop",
        program: "desktop-bridge",
        own_cache: None,
        old_cache: None,
        os_name: "Desktop",
        dialect: Dialect::Rich,
        schema: Schema::Kinds,
        can: Can {
            admit: true,
            agent: true,
            quiet_by_default: true,
            swap_read: true,
            hide_copies: true,
            rich_notices: true,
            ..RICH
        },
        deleted: NOTICES,
        history_page: 60,
        search_limit: 60,
        max_file: 128 << 20,
        call_collections: &[Collection::Regular],
        player_folder: "omawhats-mpv-",
        notice_name: "WhatsApp",
        notice_action: "Abrir conversa",
        outbox: Some("RUSTZAP_OUTBOX"),
    },
];

impl Profile {
    fn arguments(&self) -> usize {
        if self.own_cache.is_some() { 1 } else { 2 }
    }

    fn takes(&self, arguments: usize) -> bool {
        arguments == self.arguments() || arguments == 2
    }

    /// By flag, by program name, or by the number of arguments alone: then an app that sets its outbox goes first.
    pub fn choose(flag: Option<&str>, program: &str, arguments: usize) -> Option<&'static Self> {
        let mut named = PROFILES.iter().filter(|profile| profile.takes(arguments));
        if let Some(name) = flag {
            return named.find(|profile| profile.name == name);
        }
        let set = |profile: &&Self| profile.outbox.is_some_and(|name| std::env::var_os(name).is_some());
        let mut fit = PROFILES.iter().filter(|profile| profile.arguments() == arguments);
        named
            .find(|profile| program.starts_with(profile.program))
            .or_else(|| fit.clone().find(set))
            .or_else(|| fit.next())
    }
}
