// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

// Made by tools/gen_proto.py from the .proto files of whatsmeow. Do not edit.

constants! {
    pub enum CallLogRecordCallResult {
        CONNECTED = 0,
        REJECTED = 1,
        CANCELLED = 2,
        ACCEPTEDELSEWHERE = 3,
        MISSED = 4,
        INVALID = 5,
        UNAVAILABLE = 6,
        UPCOMING = 7,
        FAILED = 8,
        ABANDONED = 9,
        ONGOING = 10,
    }
}

constants! {
    pub enum CallLogRecordSilenceReason {
        NONE = 0,
        SCHEDULED = 1,
        PRIVACY = 2,
        LIGHTWEIGHT = 3,
    }
}

constants! {
    pub enum CallLogRecordCallType {
        REGULAR = 0,
        SCHEDULED_CALL = 1,
        VOICE_CHAT = 2,
    }
}

constants! {
    pub enum LabelEditActionListType {
        NONE = 0,
        UNREAD = 1,
        GROUPS = 2,
        FAVORITES = 3,
        PREDEFINED = 4,
        CUSTOM = 5,
        COMMUNITY = 6,
        SERVER_ASSIGNED = 7,
        DRAFTED = 8,
        AI_HANDOFF = 9,
        CHANNELS = 10,
        AI_RESPONDING = 11,
        ARCHIVED = 12,
        LOCKED = 13,
        INVITES = 14,
        THIRD_PARTY = 15,
        LEAD = 16,
        MENTIONS_AND_REPLIES = 17,
        REQUESTS = 18,
        BUSINESS = 19,
        ONE_ON_ONE = 20,
    }
}

constants! {
    pub enum StatusPrivacyActionStatusDistributionMode {
        ALLOW_LIST = 0,
        DENY_LIST = 1,
        CONTACTS = 2,
        CLOSE_FRIENDS = 3,
        CUSTOM_LIST = 4,
    }
}

constants! {
    pub enum WASARootSecretActionRootSecretEntryStatus {
        INACTIVE = 0,
        ACTIVE = 1,
    }
}

message! {
    pub struct SyncActionData {
        1 => index: Option<Vec<u8>>,
        2 => value: Option<Box<SyncActionValue>>,
        3 => padding: Option<Vec<u8>>,
        4 => version: Option<i32>,
    }
}

message! {
    pub struct CallLogRecord {
        1 => call_result: Option<i32>,
        2 => is_dnd_mode: Option<bool>,
        3 => silence_reason: Option<i32>,
        4 => duration: Option<i64>,
        5 => start_time: Option<i64>,
        6 => is_incoming: Option<bool>,
        7 => is_video: Option<bool>,
        8 => is_call_link: Option<bool>,
        9 => call_link_token: Option<String>,
        10 => scheduled_call_id: Option<String>,
        11 => call_id: Option<String>,
        12 => call_creator_jid: Option<String>,
        13 => group_jid: Option<String>,
        14 => participants: Vec<CallLogRecordParticipantInfo>,
        15 => call_type: Option<i32>,
    }
}

message! {
    pub struct SyncActionValue {
        1 => timestamp: Option<i64>,
        2 => star_action: Option<Box<StarAction>>,
        3 => contact_action: Option<Box<ContactAction>>,
        4 => mute_action: Option<Box<MuteAction>>,
        5 => pin_action: Option<Box<PinAction>>,
        7 => push_name_setting: Option<Box<PushNameSetting>>,
        14 => label_edit_action: Option<Box<LabelEditAction>>,
        15 => label_association_action: Option<Box<LabelAssociationAction>>,
        17 => archive_chat_action: Option<Box<ArchiveChatAction>>,
        18 => delete_message_for_me_action: Option<Box<DeleteMessageForMeAction>>,
        20 => mark_chat_as_read_action: Option<Box<MarkChatAsReadAction>>,
        21 => clear_chat_action: Option<Box<ClearChatAction>>,
        22 => delete_chat_action: Option<Box<DeleteChatAction>>,
        23 => unarchive_chats_setting: Option<Box<UnarchiveChatsSetting>>,
        29 => user_status_mute_action: Option<Box<UserStatusMuteAction>>,
        33 => sticker_action: Option<Box<StickerAction>>,
        42 => call_log_action: Option<Box<CallLogAction>>,
        44 => status_privacy: Option<Box<StatusPrivacyAction>>,
        56 => favorites_action: Option<Box<FavoritesAction>>,
        80 => nct_salt_sync_action: Option<Box<NctSaltSyncAction>>,
        89 => wasa_root_secret_action: Option<Box<WASARootSecretAction>>,
    }
}

message! {
    pub struct CallLogRecordParticipantInfo {
        1 => user_jid: Option<String>,
        2 => call_result: Option<i32>,
    }
}

message! {
    pub struct StarAction {
        1 => starred: Option<bool>,
    }
}

message! {
    pub struct ContactAction {
        1 => full_name: Option<String>,
        2 => first_name: Option<String>,
        3 => lid_jid: Option<String>,
        5 => pn_jid: Option<String>,
        6 => username: Option<String>,
    }
}

message! {
    pub struct MuteAction {
        1 => muted: Option<bool>,
        2 => mute_end_timestamp: Option<i64>,
    }
}

message! {
    pub struct PinAction {
        1 => pinned: Option<bool>,
    }
}

message! {
    pub struct PushNameSetting {
        1 => name: Option<String>,
    }
}

message! {
    pub struct LabelEditAction {
        1 => name: Option<String>,
        2 => color: Option<i32>,
        4 => deleted: Option<bool>,
        6 => is_active: Option<bool>,
        7 => type_: Option<i32>,
    }
}

message! {
    pub struct LabelAssociationAction {
        1 => labeled: Option<bool>,
    }
}

message! {
    pub struct ArchiveChatAction {
        1 => archived: Option<bool>,
        2 => message_range: Option<Box<SyncActionMessageRange>>,
    }
}

message! {
    pub struct DeleteMessageForMeAction {
        1 => delete_media: Option<bool>,
        2 => message_timestamp: Option<i64>,
    }
}

message! {
    pub struct MarkChatAsReadAction {
        1 => read: Option<bool>,
        2 => message_range: Option<Box<SyncActionMessageRange>>,
    }
}

message! {
    pub struct ClearChatAction {
        1 => message_range: Option<Box<SyncActionMessageRange>>,
    }
}

message! {
    pub struct DeleteChatAction {
        1 => message_range: Option<Box<SyncActionMessageRange>>,
    }
}

message! {
    pub struct UnarchiveChatsSetting {
        1 => unarchive_chats: Option<bool>,
    }
}

message! {
    pub struct UserStatusMuteAction {
        1 => muted: Option<bool>,
    }
}

message! {
    pub struct StickerAction {
        1 => url: Option<String>,
        2 => file_enc_sha256: Option<Vec<u8>>,
        3 => media_key: Option<Vec<u8>>,
        4 => mimetype: Option<String>,
        5 => height: Option<u32>,
        6 => width: Option<u32>,
        7 => direct_path: Option<String>,
        8 => file_length: Option<u64>,
        9 => is_favorite: Option<bool>,
        11 => is_lottie: Option<bool>,
        13 => is_avatar_sticker: Option<bool>,
        14 => audio: Option<Box<StickerAudio>>,
    }
}

message! {
    pub struct CallLogAction {
        1 => call_log_record: Option<Box<CallLogRecord>>,
    }
}

message! {
    pub struct StatusPrivacyAction {
        1 => mode: Option<i32>,
        2 => user_jid: Vec<String>,
    }
}

message! {
    pub struct FavoritesAction {
        1 => favorites: Vec<FavoritesActionFavorite>,
    }
}

message! {
    pub struct NctSaltSyncAction {
        1 => salt: Option<Vec<u8>>,
    }
}

message! {
    pub struct WASARootSecretAction {
        1 => secrets: Vec<WASARootSecretActionRootSecretEntry>,
    }
}

message! {
    pub struct SyncActionMessageRange {
        1 => last_message_timestamp: Option<i64>,
        2 => last_system_message_timestamp: Option<i64>,
        3 => messages: Vec<SyncActionMessage>,
    }
}

message! {
    pub struct StickerAudio {
        1 => url: Option<String>,
        2 => mimetype: Option<String>,
        3 => file_sha256: Option<Vec<u8>>,
        4 => file_length: Option<u64>,
        5 => seconds: Option<u32>,
        7 => media_key: Option<Vec<u8>>,
        8 => file_enc_sha256: Option<Vec<u8>>,
        9 => direct_path: Option<String>,
        10 => media_key_timestamp: Option<i64>,
        19 => waveform: Option<Vec<u8>>,
    }
}

message! {
    pub struct FavoritesActionFavorite {
        1 => id: Option<String>,
    }
}

message! {
    pub struct WASARootSecretActionRootSecretEntry {
        1 => id: Option<String>,
        2 => root_secret: Option<Vec<u8>>,
        3 => epoch: Option<i64>,
        4 => status: Option<i32>,
    }
}

message! {
    pub struct SyncActionMessage {
        1 => key: Option<Box<super::common::MessageKey>>,
        2 => timestamp: Option<i64>,
    }
}
