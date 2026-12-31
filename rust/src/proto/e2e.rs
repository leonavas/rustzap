// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

// Made by tools/gen_proto.py from the .proto files of whatsmeow. Do not edit.

use super::wire::Packed;

constants! {
    pub enum ExtendedTextMessagePreviewType {
        NONE = 0,
        VIDEO = 1,
        PLACEHOLDER = 4,
        IMAGE = 5,
        PAYMENT_LINKS = 6,
        PROFILE = 7,
    }
}

constants! {
    pub enum ProtocolMessageType {
        REVOKE = 0,
        EPHEMERAL_SETTING = 3,
        EPHEMERAL_SYNC_RESPONSE = 4,
        HISTORY_SYNC_NOTIFICATION = 5,
        APP_STATE_SYNC_KEY_SHARE = 6,
        APP_STATE_SYNC_KEY_REQUEST = 7,
        MSG_FANOUT_BACKFILL_REQUEST = 8,
        INITIAL_SECURITY_NOTIFICATION_SETTING_SYNC = 9,
        APP_STATE_FATAL_EXCEPTION_NOTIFICATION = 10,
        SHARE_PHONE_NUMBER = 11,
        MESSAGE_EDIT = 14,
        PEER_DATA_OPERATION_REQUEST_MESSAGE = 16,
        PEER_DATA_OPERATION_REQUEST_RESPONSE_MESSAGE = 17,
        REQUEST_WELCOME_MESSAGE = 18,
        BOT_FEEDBACK_MESSAGE = 19,
        MEDIA_NOTIFY_MESSAGE = 20,
        CLOUD_API_THREAD_CONTROL_NOTIFICATION = 21,
        LID_MIGRATION_MAPPING_SYNC = 22,
        REMINDER_MESSAGE = 23,
        BOT_MEMU_ONBOARDING_MESSAGE = 24,
        STATUS_MENTION_MESSAGE = 25,
        STOP_GENERATION_MESSAGE = 26,
        LIMIT_SHARING = 27,
        AI_PSI_METADATA = 28,
        AI_QUERY_FANOUT = 29,
        GROUP_MEMBER_LABEL_CHANGE = 30,
        AI_MEDIA_COLLECTION_MESSAGE = 31,
        MESSAGE_UNSCHEDULE = 32,
        CHAT_THEME_SETTING = 34,
        AI_METADATA_OPERATION = 35,
        MARK_AS_VERIFIED_ACTION = 36,
        COEX_STATE_SYNC = 37,
        ACP2_SETTING = 39,
        SHARED_DEVICE_CONTACT_HASH_KEY_SHARE = 40,
        SHARED_DEVICE_CONTACT_HASH_KEY_REQUEST = 41,
        GROUP_ROOT_KEY_REQUEST = 42,
        MEMBERSHIP_FORM_KEY_FINGERPRINT_VERIFICATION = 43,
        GROUP_ROOT_KEY_SHARE = 44,
        DRAFT_MESSAGE_SYNC = 45,
        COMPANION_RECOVERY_KEY_DISTRIBUTION = 46,
        WASA_PAIRING_CONFIRM = 47,
    }
}

constants! {
    pub enum ListMessageListType {
        UNKNOWN = 0,
        SINGLE_SELECT = 1,
        PRODUCT_LIST = 2,
    }
}

constants! {
    pub enum OrderMessageOrderStatus {
        INQUIRY = 1,
        ACCEPTED = 2,
        DECLINED = 3,
    }
}

constants! {
    pub enum ListResponseMessageListType {
        UNKNOWN = 0,
        SINGLE_SELECT = 1,
    }
}

constants! {
    pub enum ButtonsResponseMessageType {
        UNKNOWN = 0,
        DISPLAY_TEXT = 1,
    }
}

constants! {
    pub enum KeepType {
        UNKNOWN_KEEP_TYPE = 0,
        KEEP_FOR_ALL = 1,
        UNDO_KEEP_FOR_ALL = 2,
    }
}

constants! {
    pub enum PinInChatMessageType {
        UNKNOWN_TYPE = 0,
        PIN_FOR_ALL = 1,
        UNPIN_FOR_ALL = 2,
    }
}

constants! {
    pub enum CallLogMessageCallOutcome {
        CONNECTED = 0,
        MISSED = 1,
        FAILED = 2,
        REJECTED = 3,
        ACCEPTED_ELSEWHERE = 4,
        ONGOING = 5,
        SILENCED_BY_DND = 6,
        SILENCED_UNKNOWN_CALLER = 7,
    }
}

constants! {
    pub enum CallLogMessageCallType {
        REGULAR = 0,
        SCHEDULED_CALL = 1,
        VOICE_CHAT = 2,
    }
}

constants! {
    pub enum PlaceholderMessagePlaceholderType {
        MASK_LINKED_DEVICES = 0,
    }
}

constants! {
    pub enum SecretEncryptedMessageSecretEncType {
        UNKNOWN = 0,
        EVENT_EDIT = 1,
        MESSAGE_EDIT = 2,
        MESSAGE_SCHEDULE = 3,
        POLL_EDIT = 4,
        POLL_ADD_OPTION = 5,
    }
}

constants! {
    pub enum ContextInfoPairedMediaType {
        NOT_PAIRED_MEDIA = 0,
        SD_VIDEO_PARENT = 1,
        HD_VIDEO_CHILD = 2,
        SD_IMAGE_PARENT = 3,
        HD_IMAGE_CHILD = 4,
        MOTION_PHOTO_PARENT = 5,
        MOTION_PHOTO_CHILD = 6,
        HEVC_VIDEO_PARENT = 7,
        HEVC_VIDEO_CHILD = 8,
        AV1_VIDEO_PARENT = 9,
        AV1_VIDEO_CHILD = 10,
        STREAMED_VIDEO_PARENT = 11,
        STREAMED_VIDEO_CHILD = 12,
        ORIGINAL_VIDEO_CHILD = 13,
        ORIGINAL_IMAGE_CHILD = 14,
        STREAMED_HEVC_VIDEO_CHILD = 15,
        AVIF_IMAGE_CHILD = 16,
    }
}

constants! {
    pub enum HistorySyncType {
        INITIAL_BOOTSTRAP = 0,
        INITIAL_STATUS_V3 = 1,
        FULL = 2,
        RECENT = 3,
        PUSH_NAME = 4,
        NON_BLOCKING_DATA = 5,
        ON_DEMAND = 6,
        NO_HISTORY = 7,
        MESSAGE_ACCESS_STATUS = 8,
        RECENT_CONVERSATIONS_ON_DEMAND = 9,
    }
}

constants! {
    pub enum PeerDataOperationRequestType {
        UPLOAD_STICKER = 0,
        SEND_RECENT_STICKER_BOOTSTRAP = 1,
        GENERATE_LINK_PREVIEW = 2,
        HISTORY_SYNC_ON_DEMAND = 3,
        PLACEHOLDER_MESSAGE_RESEND = 4,
        WAFFLE_LINKING_NONCE_FETCH = 5,
        FULL_HISTORY_SYNC_ON_DEMAND = 6,
        COMPANION_META_NONCE_FETCH = 7,
        COMPANION_SYNCD_SNAPSHOT_FATAL_RECOVERY = 8,
        COMPANION_CANONICAL_USER_NONCE_FETCH = 9,
        HISTORY_SYNC_CHUNK_RETRY = 10,
        GALAXY_FLOW_ACTION = 11,
        BUSINESS_BROADCAST_INSIGHTS_DELIVERED_TO = 12,
        BUSINESS_BROADCAST_INSIGHTS_REFRESH = 13,
        CONTACT_REFRESH_REQUEST = 14,
        RECENT_CONVERSATIONS_ON_DEMAND_REQUEST = 15,
    }
}

constants! {
    pub enum MessageAssociationAssociationType {
        UNKNOWN = 0,
        MEDIA_ALBUM = 1,
        BOT_PLUGIN = 2,
        EVENT_COVER_IMAGE = 3,
        STATUS_POLL = 4,
        HD_VIDEO_DUAL_UPLOAD = 5,
        STATUS_EXTERNAL_RESHARE = 6,
        MEDIA_POLL = 7,
        STATUS_ADD_YOURS = 8,
        STATUS_NOTIFICATION = 9,
        HD_IMAGE_DUAL_UPLOAD = 10,
        STICKER_ANNOTATION = 11,
        MOTION_PHOTO = 12,
        STATUS_LINK_ACTION = 13,
        VIEW_ALL_REPLIES = 14,
        STATUS_ADD_YOURS_AI_IMAGINE = 15,
        STATUS_QUESTION = 16,
        STATUS_ADD_YOURS_DIWALI = 17,
        STATUS_REACTION = 18,
        HEVC_VIDEO_DUAL_UPLOAD = 19,
        POLL_ADD_OPTION = 20,
        AV1_VIDEO_DUAL_UPLOAD = 21,
        STREAMED_HD_VIDEO_DUAL_UPLOAD = 22,
        ORIGINAL_VIDEO_DUAL_UPLOAD = 23,
        ORIGINAL_IMAGE_DUAL_UPLOAD = 24,
        STREAMED_HEVC_VIDEO_DUAL_UPLOAD = 25,
        AVIF_IMAGE_DUAL_UPLOAD = 26,
    }
}

constants! {
    pub enum ButtonsMessageButtonType {
        UNKNOWN = 0,
        RESPONSE = 1,
        NATIVE_FLOW = 2,
    }
}

constants! {
    pub enum InteractiveResponseMessageBodyFormat {
        DEFAULT = 0,
        EXTENSIONS_1 = 1,
    }
}

constants! {
    pub enum PeerDataOperationRequestMessageHistorySyncOnDemandRequestMode {
        MODE_UNSPECIFIED = 0,
        INITIAL_REVERSE_HISTORY = 1,
    }
}

message! {
    pub struct Message {
        1 => conversation: Option<String>,
        2 => sender_key_distribution_message: Option<Box<SenderKeyDistributionMessage>>,
        3 => image_message: Option<Box<ImageMessage>>,
        4 => contact_message: Option<Box<ContactMessage>>,
        5 => location_message: Option<Box<LocationMessage>>,
        6 => extended_text_message: Option<Box<ExtendedTextMessage>>,
        7 => document_message: Option<Box<DocumentMessage>>,
        8 => audio_message: Option<Box<AudioMessage>>,
        9 => video_message: Option<Box<VideoMessage>>,
        12 => protocol_message: Option<Box<ProtocolMessage>>,
        13 => contacts_array_message: Option<Box<ContactsArrayMessage>>,
        18 => live_location_message: Option<Box<LiveLocationMessage>>,
        25 => template_message: Option<Box<TemplateMessage>>,
        26 => sticker_message: Option<Box<StickerMessage>>,
        28 => group_invite_message: Option<Box<GroupInviteMessage>>,
        29 => template_button_reply_message: Option<Box<TemplateButtonReplyMessage>>,
        30 => product_message: Option<Box<ProductMessage>>,
        31 => device_sent_message: Option<Box<DeviceSentMessage>>,
        35 => message_context_info: Option<Box<MessageContextInfo>>,
        36 => list_message: Option<Box<ListMessage>>,
        37 => view_once_message: Option<Box<FutureProofMessage>>,
        38 => order_message: Option<Box<OrderMessage>>,
        39 => list_response_message: Option<Box<ListResponseMessage>>,
        40 => ephemeral_message: Option<Box<FutureProofMessage>>,
        42 => buttons_message: Option<Box<ButtonsMessage>>,
        43 => buttons_response_message: Option<Box<ButtonsResponseMessage>>,
        45 => interactive_message: Option<Box<InteractiveMessage>>,
        46 => reaction_message: Option<Box<ReactionMessage>>,
        47 => sticker_sync_rmr_message: Option<Box<StickerSyncRMRMessage>>,
        48 => interactive_response_message: Option<Box<InteractiveResponseMessage>>,
        49 => poll_creation_message: Option<Box<PollCreationMessage>>,
        50 => poll_update_message: Option<Box<PollUpdateMessage>>,
        51 => keep_in_chat_message: Option<Box<KeepInChatMessage>>,
        53 => document_with_caption_message: Option<Box<FutureProofMessage>>,
        55 => view_once_message_v2: Option<Box<FutureProofMessage>>,
        56 => enc_reaction_message: Option<Box<EncReactionMessage>>,
        58 => edited_message: Option<Box<FutureProofMessage>>,
        59 => view_once_message_v2_extension: Option<Box<FutureProofMessage>>,
        60 => poll_creation_message_v2: Option<Box<PollCreationMessage>>,
        62 => group_mentioned_message: Option<Box<FutureProofMessage>>,
        63 => pin_in_chat_message: Option<Box<PinInChatMessage>>,
        64 => poll_creation_message_v3: Option<Box<PollCreationMessage>>,
        66 => ptv_message: Option<Box<VideoMessage>>,
        67 => bot_invoke_message: Option<Box<FutureProofMessage>>,
        69 => call_log_messsage: Option<Box<CallLogMessage>>,
        70 => message_history_bundle: Option<Box<MessageHistoryBundle>>,
        71 => enc_comment_message: Option<Box<EncCommentMessage>>,
        74 => lottie_sticker_message: Option<Box<FutureProofMessage>>,
        75 => event_message: Option<Box<EventMessage>>,
        76 => enc_event_response_message: Option<Box<EncEventResponseMessage>>,
        77 => comment_message: Option<Box<CommentMessage>>,
        80 => placeholder_message: Option<Box<PlaceholderMessage>>,
        82 => secret_encrypted_message: Option<Box<SecretEncryptedMessage>>,
        83 => album_message: Option<Box<AlbumMessage>>,
        86 => sticker_pack_message: Option<Box<StickerPackMessage>>,
        91 => associated_child_message: Option<Box<FutureProofMessage>>,
        97 => rich_response_message: Option<Box<AIRichResponseMessage>>,
        104 => bot_forwarded_message: Option<Box<FutureProofMessage>>,
        107 => question_response_message: Option<Box<QuestionResponseMessage>>,
        111 => poll_creation_message_v5: Option<Box<PollCreationMessage>>,
        118 => spoiler_message: Option<Box<FutureProofMessage>>,
        119 => poll_creation_message_v6: Option<Box<PollCreationMessage>>,
        120 => conditional_reveal_message: Option<Box<ConditionalRevealMessage>>,
        127 => root_secret_distribute_message: Option<Box<RootSecretDistributeMessage>>,
        134 => audio_sticker_message: Option<Box<FutureProofMessage>>,
    }
}

message! {
    pub struct PollVoteMessage {
        1 => selected_options: Vec<Vec<u8>>,
    }
}

message! {
    pub struct SenderKeyDistributionMessage {
        1 => group_id: Option<String>,
        2 => axolotl_sender_key_distribution_message: Option<Vec<u8>>,
    }
}

message! {
    pub struct ImageMessage {
        1 => url: Option<String>,
        2 => mimetype: Option<String>,
        3 => caption: Option<String>,
        4 => file_sha256: Option<Vec<u8>>,
        5 => file_length: Option<u64>,
        6 => height: Option<u32>,
        7 => width: Option<u32>,
        8 => media_key: Option<Vec<u8>>,
        9 => file_enc_sha256: Option<Vec<u8>>,
        11 => direct_path: Option<String>,
        12 => media_key_timestamp: Option<i64>,
        16 => jpeg_thumbnail: Option<Vec<u8>>,
        17 => context_info: Option<Box<ContextInfo>>,
        26 => thumbnail_direct_path: Option<String>,
        27 => thumbnail_sha256: Option<Vec<u8>>,
        28 => thumbnail_enc_sha256: Option<Vec<u8>>,
        29 => static_url: Option<String>,
    }
}

message! {
    pub struct ContactMessage {
        1 => display_name: Option<String>,
        16 => vcard: Option<String>,
        17 => context_info: Option<Box<ContextInfo>>,
    }
}

message! {
    pub struct LocationMessage {
        1 => degrees_latitude: Option<f64>,
        2 => degrees_longitude: Option<f64>,
        3 => name: Option<String>,
        4 => address: Option<String>,
        5 => url: Option<String>,
        6 => is_live: Option<bool>,
        11 => comment: Option<String>,
        16 => jpeg_thumbnail: Option<Vec<u8>>,
        17 => context_info: Option<Box<ContextInfo>>,
    }
}

message! {
    pub struct ExtendedTextMessage {
        1 => text: Option<String>,
        2 => matched_text: Option<String>,
        5 => description: Option<String>,
        6 => title: Option<String>,
        10 => preview_type: Option<i32>,
        16 => jpeg_thumbnail: Option<Vec<u8>>,
        17 => context_info: Option<Box<ContextInfo>>,
        19 => thumbnail_direct_path: Option<String>,
        20 => thumbnail_sha256: Option<Vec<u8>>,
        21 => thumbnail_enc_sha256: Option<Vec<u8>>,
        22 => media_key: Option<Vec<u8>>,
        23 => media_key_timestamp: Option<i64>,
        24 => thumbnail_height: Option<u32>,
        25 => thumbnail_width: Option<u32>,
    }
}

message! {
    pub struct DocumentMessage {
        1 => url: Option<String>,
        2 => mimetype: Option<String>,
        3 => title: Option<String>,
        4 => file_sha256: Option<Vec<u8>>,
        5 => file_length: Option<u64>,
        6 => page_count: Option<u32>,
        7 => media_key: Option<Vec<u8>>,
        8 => file_name: Option<String>,
        9 => file_enc_sha256: Option<Vec<u8>>,
        10 => direct_path: Option<String>,
        11 => media_key_timestamp: Option<i64>,
        13 => thumbnail_direct_path: Option<String>,
        14 => thumbnail_sha256: Option<Vec<u8>>,
        15 => thumbnail_enc_sha256: Option<Vec<u8>>,
        16 => jpeg_thumbnail: Option<Vec<u8>>,
        17 => context_info: Option<Box<ContextInfo>>,
        18 => thumbnail_height: Option<u32>,
        19 => thumbnail_width: Option<u32>,
        20 => caption: Option<String>,
    }
}

message! {
    pub struct AudioMessage {
        1 => url: Option<String>,
        2 => mimetype: Option<String>,
        3 => file_sha256: Option<Vec<u8>>,
        4 => file_length: Option<u64>,
        5 => seconds: Option<u32>,
        6 => ptt: Option<bool>,
        7 => media_key: Option<Vec<u8>>,
        8 => file_enc_sha256: Option<Vec<u8>>,
        9 => direct_path: Option<String>,
        10 => media_key_timestamp: Option<i64>,
        17 => context_info: Option<Box<ContextInfo>>,
        18 => streaming_sidecar: Option<Vec<u8>>,
        19 => waveform: Option<Vec<u8>>,
        24 => caption: Option<String>,
    }
}

message! {
    pub struct VideoMessage {
        1 => url: Option<String>,
        2 => mimetype: Option<String>,
        3 => file_sha256: Option<Vec<u8>>,
        4 => file_length: Option<u64>,
        5 => seconds: Option<u32>,
        6 => media_key: Option<Vec<u8>>,
        7 => caption: Option<String>,
        8 => gif_playback: Option<bool>,
        9 => height: Option<u32>,
        10 => width: Option<u32>,
        11 => file_enc_sha256: Option<Vec<u8>>,
        13 => direct_path: Option<String>,
        14 => media_key_timestamp: Option<i64>,
        16 => jpeg_thumbnail: Option<Vec<u8>>,
        17 => context_info: Option<Box<ContextInfo>>,
        18 => streaming_sidecar: Option<Vec<u8>>,
        21 => thumbnail_direct_path: Option<String>,
        22 => thumbnail_sha256: Option<Vec<u8>>,
        23 => thumbnail_enc_sha256: Option<Vec<u8>>,
        24 => static_url: Option<String>,
    }
}

message! {
    pub struct ProtocolMessage {
        1 => key: Option<Box<super::common::MessageKey>>,
        2 => type_: Option<i32>,
        4 => ephemeral_expiration: Option<u32>,
        5 => ephemeral_setting_timestamp: Option<i64>,
        6 => history_sync_notification: Option<Box<HistorySyncNotification>>,
        7 => app_state_sync_key_share: Option<Box<AppStateSyncKeyShare>>,
        8 => app_state_sync_key_request: Option<Box<AppStateSyncKeyRequest>>,
        10 => app_state_fatal_exception_notification: Option<Box<AppStateFatalExceptionNotification>>,
        14 => edited_message: Option<Box<Message>>,
        15 => timestamp_ms: Option<i64>,
        16 => peer_data_operation_request_message: Option<Box<PeerDataOperationRequestMessage>>,
        17 => peer_data_operation_request_response_message: Option<Box<PeerDataOperationRequestResponseMessage>>,
        23 => lid_migration_mapping_sync_message: Option<Box<LIDMigrationMappingSyncMessage>>,
    }
}

message! {
    pub struct ContactsArrayMessage {
        1 => display_name: Option<String>,
        2 => contacts: Vec<ContactMessage>,
        17 => context_info: Option<Box<ContextInfo>>,
    }
}

message! {
    pub struct LiveLocationMessage {
        1 => degrees_latitude: Option<f64>,
        2 => degrees_longitude: Option<f64>,
        6 => caption: Option<String>,
        16 => jpeg_thumbnail: Option<Vec<u8>>,
        17 => context_info: Option<Box<ContextInfo>>,
    }
}

message! {
    pub struct TemplateMessage {
        2 => hydrated_four_row_template: Option<Box<TemplateMessageHydratedFourRowTemplate>>,
        3 => context_info: Option<Box<ContextInfo>>,
        4 => hydrated_template: Option<Box<TemplateMessageHydratedFourRowTemplate>>,
        5 => interactive_message_template: Option<Box<InteractiveMessage>>,
    }
}

message! {
    pub struct StickerMessage {
        1 => url: Option<String>,
        2 => file_sha256: Option<Vec<u8>>,
        3 => file_enc_sha256: Option<Vec<u8>>,
        4 => media_key: Option<Vec<u8>>,
        5 => mimetype: Option<String>,
        6 => height: Option<u32>,
        7 => width: Option<u32>,
        8 => direct_path: Option<String>,
        9 => file_length: Option<u64>,
        10 => media_key_timestamp: Option<i64>,
        13 => is_animated: Option<bool>,
        17 => context_info: Option<Box<ContextInfo>>,
        19 => is_avatar: Option<bool>,
        21 => is_lottie: Option<bool>,
        26 => audio_message: Option<Box<AudioMessage>>,
    }
}

message! {
    pub struct GroupInviteMessage {
        1 => group_jid: Option<String>,
        2 => invite_code: Option<String>,
        4 => group_name: Option<String>,
        5 => jpeg_thumbnail: Option<Vec<u8>>,
        6 => caption: Option<String>,
        7 => context_info: Option<Box<ContextInfo>>,
    }
}

message! {
    pub struct TemplateButtonReplyMessage {
        2 => selected_display_text: Option<String>,
        3 => context_info: Option<Box<ContextInfo>>,
    }
}

message! {
    pub struct ProductMessage {
        5 => body: Option<String>,
        6 => footer: Option<String>,
        17 => context_info: Option<Box<ContextInfo>>,
    }
}

message! {
    pub struct DeviceSentMessage {
        1 => destination_jid: Option<String>,
        2 => message: Option<Box<Message>>,
        3 => phash: Option<String>,
    }
}

message! {
    pub struct MessageContextInfo {
        3 => message_secret: Option<Vec<u8>>,
        6 => bot_message_secret: Option<Vec<u8>>,
        7 => bot_metadata: Option<Box<super::ai_common::BotMetadata>>,
        10 => message_association: Option<Box<MessageAssociation>>,
    }
}

message! {
    pub struct ListMessage {
        1 => title: Option<String>,
        2 => description: Option<String>,
        3 => button_text: Option<String>,
        4 => list_type: Option<i32>,
        7 => footer_text: Option<String>,
        8 => context_info: Option<Box<ContextInfo>>,
    }
}

message! {
    pub struct FutureProofMessage {
        1 => message: Option<Box<Message>>,
    }
}

message! {
    pub struct OrderMessage {
        2 => thumbnail: Option<Vec<u8>>,
        4 => status: Option<i32>,
        6 => message: Option<String>,
        9 => token: Option<String>,
        17 => context_info: Option<Box<ContextInfo>>,
    }
}

message! {
    pub struct ListResponseMessage {
        1 => title: Option<String>,
        2 => list_type: Option<i32>,
        4 => context_info: Option<Box<ContextInfo>>,
        5 => description: Option<String>,
    }
}

message! {
    pub struct ButtonsMessage {
        1 => text: Option<String>,
        2 => document_message: Option<Box<DocumentMessage>>,
        3 => image_message: Option<Box<ImageMessage>>,
        4 => video_message: Option<Box<VideoMessage>>,
        5 => location_message: Option<Box<LocationMessage>>,
        6 => content_text: Option<String>,
        7 => footer_text: Option<String>,
        8 => context_info: Option<Box<ContextInfo>>,
        9 => buttons: Vec<ButtonsMessageButton>,
    }
}

message! {
    pub struct ButtonsResponseMessage {
        2 => selected_display_text: Option<String>,
        3 => context_info: Option<Box<ContextInfo>>,
        4 => type_: Option<i32>,
    }
}

message! {
    pub struct InteractiveMessage {
        1 => header: Option<Box<InteractiveMessageHeader>>,
        2 => body: Option<Box<InteractiveMessageBody>>,
        3 => footer: Option<Box<InteractiveMessageFooter>>,
        6 => native_flow_message: Option<Box<InteractiveMessageNativeFlowMessage>>,
        7 => carousel_message: Option<Box<InteractiveMessageCarouselMessage>>,
        15 => context_info: Option<Box<ContextInfo>>,
    }
}

message! {
    pub struct ReactionMessage {
        1 => key: Option<Box<super::common::MessageKey>>,
        2 => text: Option<String>,
        4 => sender_timestamp_ms: Option<i64>,
    }
}

message! {
    pub struct StickerSyncRMRMessage {

    }
}

message! {
    pub struct InteractiveResponseMessage {
        1 => body: Option<Box<InteractiveResponseMessageBody>>,
        15 => context_info: Option<Box<ContextInfo>>,
    }
}

message! {
    pub struct PollCreationMessage {
        2 => name: Option<String>,
        3 => options: Vec<PollCreationMessageOption>,
        4 => selectable_options_count: Option<u32>,
        5 => context_info: Option<Box<ContextInfo>>,
        9 => end_time: Option<i64>,
    }
}

message! {
    pub struct PollUpdateMessage {
        1 => poll_creation_message_key: Option<Box<super::common::MessageKey>>,
        2 => vote: Option<Box<PollEncValue>>,
        4 => sender_timestamp_ms: Option<i64>,
    }
}

message! {
    pub struct KeepInChatMessage {
        1 => key: Option<Box<super::common::MessageKey>>,
        2 => keep_type: Option<i32>,
        3 => timestamp_ms: Option<i64>,
    }
}

message! {
    pub struct EncReactionMessage {
        1 => target_message_key: Option<Box<super::common::MessageKey>>,
        2 => enc_payload: Option<Vec<u8>>,
        3 => enc_iv: Option<Vec<u8>>,
    }
}

message! {
    pub struct MessageSecretMessage {
        2 => enc_iv: Option<Vec<u8>>,
        3 => enc_payload: Option<Vec<u8>>,
    }
}

message! {
    pub struct PinInChatMessage {
        1 => key: Option<Box<super::common::MessageKey>>,
        2 => type_: Option<i32>,
        3 => sender_timestamp_ms: Option<i64>,
    }
}

message! {
    pub struct CallLogMessage {
        1 => is_video: Option<bool>,
        2 => call_outcome: Option<i32>,
        3 => duration_secs: Option<i64>,
        4 => call_type: Option<i32>,
        5 => participants: Vec<CallLogMessageCallParticipant>,
    }
}

message! {
    pub struct MessageHistoryBundle {
        1 => mimetype: Option<String>,
        2 => file_sha256: Option<Vec<u8>>,
        3 => media_key: Option<Vec<u8>>,
        4 => file_enc_sha256: Option<Vec<u8>>,
        5 => direct_path: Option<String>,
        6 => media_key_timestamp: Option<i64>,
        7 => context_info: Option<Box<ContextInfo>>,
    }
}

message! {
    pub struct EncCommentMessage {
        1 => target_message_key: Option<Box<super::common::MessageKey>>,
        2 => enc_payload: Option<Vec<u8>>,
        3 => enc_iv: Option<Vec<u8>>,
    }
}

message! {
    pub struct EventMessage {
        1 => context_info: Option<Box<ContextInfo>>,
        2 => is_canceled: Option<bool>,
        3 => name: Option<String>,
        4 => description: Option<String>,
        5 => location: Option<Box<LocationMessage>>,
        7 => start_time: Option<i64>,
        8 => end_time: Option<i64>,
    }
}

message! {
    pub struct EncEventResponseMessage {
        2 => enc_payload: Option<Vec<u8>>,
        3 => enc_iv: Option<Vec<u8>>,
    }
}

message! {
    pub struct CommentMessage {
        1 => message: Option<Box<Message>>,
        2 => target_message_key: Option<Box<super::common::MessageKey>>,
    }
}

message! {
    pub struct PlaceholderMessage {
        1 => type_: Option<i32>,
    }
}

message! {
    pub struct SecretEncryptedMessage {
        1 => target_message_key: Option<Box<super::common::MessageKey>>,
        2 => enc_payload: Option<Vec<u8>>,
        3 => enc_iv: Option<Vec<u8>>,
        4 => secret_enc_type: Option<i32>,
    }
}

message! {
    pub struct AlbumMessage {
        17 => context_info: Option<Box<ContextInfo>>,
    }
}

message! {
    pub struct StickerPackMessage {
        2 => name: Option<String>,
        4 => stickers: Vec<StickerPackMessageSticker>,
        5 => file_length: Option<u64>,
        6 => file_sha256: Option<Vec<u8>>,
        7 => file_enc_sha256: Option<Vec<u8>>,
        8 => media_key: Option<Vec<u8>>,
        9 => direct_path: Option<String>,
        10 => caption: Option<String>,
        11 => context_info: Option<Box<ContextInfo>>,
        13 => media_key_timestamp: Option<i64>,
        15 => thumbnail_direct_path: Option<String>,
        16 => thumbnail_sha256: Option<Vec<u8>>,
        17 => thumbnail_enc_sha256: Option<Vec<u8>>,
        18 => thumbnail_height: Option<u32>,
        19 => thumbnail_width: Option<u32>,
    }
}

message! {
    pub struct AIRichResponseMessage {
        2 => submessages: Vec<super::ai_common_deprecated::AIRichResponseSubMessage>,
        3 => unified_response: Option<Box<super::ai_common::AIRichResponseUnifiedResponse>>,
        4 => context_info: Option<Box<ContextInfo>>,
    }
}

message! {
    pub struct QuestionResponseMessage {
        1 => key: Option<Box<super::common::MessageKey>>,
        2 => text: Option<String>,
    }
}

message! {
    pub struct ConditionalRevealMessage {
        1 => enc_payload: Option<Vec<u8>>,
        2 => enc_iv: Option<Vec<u8>>,
        4 => reveal_key_id: Option<String>,
    }
}

message! {
    pub struct RootSecretDistributeMessage {
        1 => chat_jid: Option<String>,
    }
}

message! {
    pub struct ContextInfo {
        1 => stanza_id: Option<String>,
        2 => participant: Option<String>,
        3 => quoted_message: Option<Box<Message>>,
        4 => remote_jid: Option<String>,
        15 => mentioned_jid: Vec<String>,
        21 => forwarding_score: Option<u32>,
        22 => is_forwarded: Option<bool>,
        25 => expiration: Option<u32>,
        26 => ephemeral_setting_timestamp: Option<i64>,
        59 => paired_media_type: Option<i32>,
        70 => non_jid_mentions: Option<u32>,
        73 => is_spoiler: Option<bool>,
    }
}

message! {
    pub struct HistorySyncNotification {
        1 => file_sha256: Option<Vec<u8>>,
        2 => file_length: Option<u64>,
        3 => media_key: Option<Vec<u8>>,
        4 => file_enc_sha256: Option<Vec<u8>>,
        5 => direct_path: Option<String>,
        6 => sync_type: Option<i32>,
        7 => chunk_order: Option<u32>,
        9 => progress: Option<u32>,
        11 => initial_hist_bootstrap_inline_payload: Option<Vec<u8>>,
        14 => enc_handle: Option<String>,
    }
}

message! {
    pub struct AppStateSyncKeyShare {
        1 => keys: Vec<AppStateSyncKey>,
    }
}

message! {
    pub struct AppStateSyncKeyRequest {
        1 => key_ids: Vec<AppStateSyncKeyId>,
    }
}

message! {
    pub struct AppStateFatalExceptionNotification {
        1 => collection_names: Vec<String>,
        2 => timestamp: Option<i64>,
    }
}

message! {
    pub struct PeerDataOperationRequestMessage {
        1 => peer_data_operation_request_type: Option<i32>,
        4 => history_sync_on_demand_request: Option<Box<PeerDataOperationRequestMessageHistorySyncOnDemandRequest>>,
        5 => placeholder_message_resend_request: Vec<PeerDataOperationRequestMessagePlaceholderMessageResendRequest>,
        7 => syncd_collection_fatal_recovery_request: Option<Box<PeerDataOperationRequestMessageSyncDCollectionFatalRecoveryRequest>>,
    }
}

message! {
    pub struct PeerDataOperationRequestResponseMessage {
        1 => peer_data_operation_request_type: Option<i32>,
        2 => stanza_id: Option<String>,
        3 => peer_data_operation_result: Vec<PeerDataOperationRequestResponseMessagePeerDataOperationResult>,
    }
}

message! {
    pub struct LIDMigrationMappingSyncMessage {
        1 => encoded_mapping_payload: Option<Vec<u8>>,
    }
}

message! {
    pub struct TemplateMessageHydratedFourRowTemplate {
        1 => document_message: Option<Box<DocumentMessage>>,
        2 => hydrated_title_text: Option<String>,
        3 => image_message: Option<Box<ImageMessage>>,
        4 => video_message: Option<Box<VideoMessage>>,
        5 => location_message: Option<Box<LocationMessage>>,
        6 => hydrated_content_text: Option<String>,
        7 => hydrated_footer_text: Option<String>,
        8 => hydrated_buttons: Vec<HydratedTemplateButton>,
    }
}

message! {
    pub struct MessageAssociation {
        1 => association_type: Option<i32>,
        2 => parent_message_key: Option<Box<super::common::MessageKey>>,
    }
}

message! {
    pub struct ButtonsMessageButton {
        2 => button_text: Option<Box<ButtonsMessageButtonButtonText>>,
        3 => type_: Option<i32>,
        4 => native_flow_info: Option<Box<ButtonsMessageButtonNativeFlowInfo>>,
    }
}

message! {
    pub struct InteractiveMessageNativeFlowMessage {
        1 => buttons: Vec<InteractiveMessageNativeFlowMessageNativeFlowButton>,
    }
}

message! {
    pub struct InteractiveMessageCarouselMessage {
        1 => cards: Vec<InteractiveMessage>,
    }
}

message! {
    pub struct InteractiveMessageHeader {
        1 => title: Option<String>,
        3 => document_message: Option<Box<DocumentMessage>>,
        4 => image_message: Option<Box<ImageMessage>>,
        6 => jpeg_thumbnail: Option<Vec<u8>>,
        7 => video_message: Option<Box<VideoMessage>>,
        8 => location_message: Option<Box<LocationMessage>>,
        9 => product_message: Option<Box<ProductMessage>>,
    }
}

message! {
    pub struct InteractiveMessageBody {
        1 => text: Option<String>,
    }
}

message! {
    pub struct InteractiveMessageFooter {
        1 => text: Option<String>,
        2 => audio_message: Option<Box<AudioMessage>>,
    }
}

message! {
    pub struct InteractiveResponseMessageBody {
        1 => text: Option<String>,
        2 => format: Option<i32>,
    }
}

message! {
    pub struct PollCreationMessageOption {
        1 => option_name: Option<String>,
    }
}

message! {
    pub struct PollEncValue {
        1 => enc_payload: Option<Vec<u8>>,
        2 => enc_iv: Option<Vec<u8>>,
    }
}

message! {
    pub struct CallLogMessageCallParticipant {
        1 => jid: Option<String>,
        2 => call_outcome: Option<i32>,
    }
}

message! {
    pub struct StickerPackMessageSticker {
        1 => file_name: Option<String>,
        2 => is_animated: Option<bool>,
        5 => is_lottie: Option<bool>,
        6 => mimetype: Option<String>,
        8 => audio: Option<Box<StickerPackMessageStickerAudio>>,
    }
}

message! {
    pub struct AppStateSyncKey {
        1 => key_id: Option<Box<AppStateSyncKeyId>>,
        2 => key_data: Option<Box<AppStateSyncKeyData>>,
    }
}

message! {
    pub struct AppStateSyncKeyId {
        1 => key_id: Option<Vec<u8>>,
    }
}

message! {
    pub struct PeerDataOperationRequestMessageHistorySyncOnDemandRequest {
        1 => chat_jid: Option<String>,
        2 => oldest_msg_id: Option<String>,
        3 => oldest_msg_from_me: Option<bool>,
        4 => on_demand_msg_count: Option<i32>,
        5 => oldest_msg_timestamp_ms: Option<i64>,
        8 => mode: Option<i32>,
    }
}

message! {
    pub struct PeerDataOperationRequestMessagePlaceholderMessageResendRequest {
        1 => message_key: Option<Box<super::common::MessageKey>>,
    }
}

message! {
    pub struct PeerDataOperationRequestMessageSyncDCollectionFatalRecoveryRequest {
        1 => collection_name: Option<String>,
        2 => timestamp: Option<i64>,
    }
}

message! {
    pub struct PeerDataOperationRequestResponseMessagePeerDataOperationResult {
        2 => sticker_message: Option<Box<StickerMessage>>,
        4 => placeholder_message_resend_response: Option<Box<PeerDataOperationRequestResponseMessagePeerDataOperationResultPlaceholderMessageResendResponse>>,
        8 => syncd_snapshot_fatal_recovery_response: Option<Box<PeerDataOperationRequestResponseMessagePeerDataOperationResultSyncDSnapshotFatalRecoveryResponse>>,
    }
}

message! {
    pub struct HydratedTemplateButton {
        1 => quick_reply_button: Option<Box<HydratedTemplateButtonHydratedQuickReplyButton>>,
        2 => url_button: Option<Box<HydratedTemplateButtonHydratedURLButton>>,
        3 => call_button: Option<Box<HydratedTemplateButtonHydratedCallButton>>,
        4 => index: Option<u32>,
    }
}

message! {
    pub struct ButtonsMessageButtonButtonText {
        1 => display_text: Option<String>,
    }
}

message! {
    pub struct ButtonsMessageButtonNativeFlowInfo {
        1 => name: Option<String>,
        2 => params_json: Option<String>,
    }
}

message! {
    pub struct InteractiveMessageNativeFlowMessageNativeFlowButton {
        1 => name: Option<String>,
        2 => button_params_json: Option<String>,
    }
}

message! {
    pub struct StickerPackMessageStickerAudio {
        1 => file_name: Option<String>,
        2 => file_sha256: Option<Vec<u8>>,
        3 => mimetype: Option<String>,
        4 => waveform: Option<Vec<u8>>,
    }
}

message! {
    pub struct AppStateSyncKeyData {
        1 => key_data: Option<Vec<u8>>,
        2 => fingerprint: Option<Box<AppStateSyncKeyFingerprint>>,
        3 => timestamp: Option<i64>,
    }
}

message! {
    pub struct PeerDataOperationRequestResponseMessagePeerDataOperationResultPlaceholderMessageResendResponse {
        1 => web_message_info_bytes: Option<Vec<u8>>,
    }
}

message! {
    pub struct PeerDataOperationRequestResponseMessagePeerDataOperationResultSyncDSnapshotFatalRecoveryResponse {
        1 => collection_snapshot: Option<Vec<u8>>,
        2 => is_compressed: Option<bool>,
    }
}

message! {
    pub struct HydratedTemplateButtonHydratedQuickReplyButton {
        1 => display_text: Option<String>,
        2 => id: Option<String>,
    }
}

message! {
    pub struct HydratedTemplateButtonHydratedURLButton {
        1 => display_text: Option<String>,
        2 => url: Option<String>,
    }
}

message! {
    pub struct HydratedTemplateButtonHydratedCallButton {
        1 => display_text: Option<String>,
        2 => phone_number: Option<String>,
    }
}

message! {
    pub struct AppStateSyncKeyFingerprint {
        1 => raw_id: Option<u32>,
        2 => current_index: Option<u32>,
        3 => device_indexes: Packed<u32>,
    }
}
