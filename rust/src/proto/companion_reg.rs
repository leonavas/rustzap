// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

// Made by tools/gen_proto.py from the .proto files of whatsmeow. Do not edit.

constants! {
    pub enum DevicePropsPlatformType {
        UNKNOWN = 0,
        CHROME = 1,
        FIREFOX = 2,
        IE = 3,
        OPERA = 4,
        SAFARI = 5,
        EDGE = 6,
        DESKTOP = 7,
        IPAD = 8,
        ANDROID_TABLET = 9,
        OHANA = 10,
        ALOHA = 11,
        CATALINA = 12,
        TCL_TV = 13,
        IOS_PHONE = 14,
        IOS_CATALYST = 15,
        ANDROID_PHONE = 16,
        ANDROID_AMBIGUOUS = 17,
        WEAR_OS = 18,
        AR_WRIST = 19,
        AR_DEVICE = 20,
        UWP = 21,
        VR = 22,
        CLOUD_API = 23,
        SMARTGLASSES = 24,
    }
}

message! {
    pub struct DeviceProps {
        1 => os: Option<String>,
        2 => version: Option<Box<DevicePropsAppVersion>>,
        3 => platform_type: Option<i32>,
        4 => require_full_sync: Option<bool>,
        5 => history_sync_config: Option<Box<DevicePropsHistorySyncConfig>>,
    }
}

message! {
    pub struct ClientPairingProps {
        1 => is_chat_db_lid_migrated: Option<bool>,
        2 => is_syncd_pure_lid_session: Option<bool>,
        3 => is_syncd_snapshot_recovery_enabled: Option<bool>,
        4 => is_hs_thumbnail_sync_enabled: Option<bool>,
        5 => subscription_sync_payload: Option<Vec<u8>>,
    }
}

message! {
    pub struct DevicePropsAppVersion {
        1 => primary: Option<u32>,
        2 => secondary: Option<u32>,
        3 => tertiary: Option<u32>,
    }
}

message! {
    pub struct DevicePropsHistorySyncConfig {
        1 => full_sync_days_limit: Option<u32>,
        2 => full_sync_size_mb_limit: Option<u32>,
        3 => storage_quota_mb: Option<u32>,
        4 => inline_initial_payload_in_e2_ee_msg: Option<bool>,
        5 => recent_sync_days_limit: Option<u32>,
        6 => support_call_log_history: Option<bool>,
        7 => support_bot_user_agent_chat_history: Option<bool>,
        8 => support_cag_reactions_and_polls: Option<bool>,
        9 => support_biz_hosted_msg: Option<bool>,
        10 => support_recent_sync_chunk_message_count_tuning: Option<bool>,
        11 => support_hosted_group_msg: Option<bool>,
        12 => support_fbid_bot_chat_history: Option<bool>,
        13 => support_add_on_history_sync_migration: Option<bool>,
        14 => support_message_association: Option<bool>,
        15 => support_group_history: Option<bool>,
        16 => on_demand_ready: Option<bool>,
        17 => support_guest_chat: Option<bool>,
        18 => complete_on_demand_ready: Option<bool>,
        19 => thumbnail_sync_days_limit: Option<u32>,
        20 => initial_sync_max_messages_per_chat: Option<u32>,
        21 => support_manus_history: Option<bool>,
        22 => support_hatch_history: Option<bool>,
        23 => supported_bot_channel_fbids: Vec<String>,
        24 => support_inline_contacts: Option<bool>,
    }
}
