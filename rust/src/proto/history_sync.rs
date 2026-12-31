// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

// Made by tools/gen_proto.py from the .proto files of whatsmeow. Do not edit.

constants! {
    pub enum HistorySyncHistorySyncType {
        INITIAL_BOOTSTRAP = 0,
        INITIAL_STATUS_V3 = 1,
        FULL = 2,
        RECENT = 3,
        PUSH_NAME = 4,
        NON_BLOCKING_DATA = 5,
        ON_DEMAND = 6,
        RECENT_CONVERSATIONS_ON_DEMAND = 9,
    }
}

constants! {
    pub enum GroupParticipantRank {
        REGULAR = 0,
        ADMIN = 1,
        SUPERADMIN = 2,
    }
}

message! {
    pub struct HistorySync {
        1 => sync_type: Option<i32>,
        2 => conversations: Vec<Conversation>,
        5 => chunk_order: Option<u32>,
        6 => progress: Option<u32>,
        7 => pushnames: Vec<Pushname>,
        8 => global_settings: Option<Box<GlobalSettings>>,
        13 => call_log_records: Vec<super::sync_action::CallLogRecord>,
        15 => phone_number_to_lid_mappings: Vec<PhoneNumberToLIDMapping>,
        16 => companion_meta_nonce: Option<String>,
        19 => nct_salt: Option<Vec<u8>>,
    }
}

message! {
    pub struct Conversation {
        1 => id: Option<String>,
        2 => messages: Vec<HistorySyncMsg>,
        3 => new_jid: Option<String>,
        6 => unread_count: Option<u32>,
        7 => read_only: Option<bool>,
        9 => ephemeral_expiration: Option<u32>,
        10 => ephemeral_setting_timestamp: Option<i64>,
        12 => conversation_timestamp: Option<u64>,
        13 => name: Option<String>,
        16 => archived: Option<bool>,
        19 => marked_as_unread: Option<bool>,
        20 => participant: Vec<GroupParticipant>,
        21 => tc_token: Option<Vec<u8>>,
        22 => tc_token_timestamp: Option<u64>,
        24 => pinned: Option<u32>,
        25 => mute_end_time: Option<u64>,
        28 => tc_token_sender_timestamp: Option<u64>,
        29 => suspended: Option<bool>,
        31 => created_at: Option<u64>,
        33 => description: Option<String>,
        38 => display_name: Option<String>,
        39 => pn_jid: Option<String>,
        42 => lid_jid: Option<String>,
        43 => username: Option<String>,
        46 => locked: Option<bool>,
    }
}

message! {
    pub struct Pushname {
        1 => id: Option<String>,
        2 => pushname: Option<String>,
    }
}

message! {
    pub struct GlobalSettings {
        20 => chat_db_lid_migration_timestamp: Option<i64>,
    }
}

message! {
    pub struct PhoneNumberToLIDMapping {
        1 => pn_jid: Option<String>,
        2 => lid_jid: Option<String>,
    }
}

message! {
    pub struct HistorySyncMsg {
        1 => message: Option<Box<super::web::WebMessageInfo>>,
    }
}

message! {
    pub struct GroupParticipant {
        1 => user_jid: Option<String>,
        2 => rank: Option<i32>,
    }
}
