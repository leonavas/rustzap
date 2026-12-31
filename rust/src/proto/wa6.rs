// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

// Made by tools/gen_proto.py from the .proto files of whatsmeow. Do not edit.

constants! {
    pub enum ClientPayloadConnectType {
        CELLULAR_UNKNOWN = 0,
        WIFI_UNKNOWN = 1,
        CELLULAR_EDGE = 100,
        CELLULAR_IDEN = 101,
        CELLULAR_UMTS = 102,
        CELLULAR_EVDO = 103,
        CELLULAR_GPRS = 104,
        CELLULAR_HSDPA = 105,
        CELLULAR_HSUPA = 106,
        CELLULAR_HSPA = 107,
        CELLULAR_CDMA = 108,
        CELLULAR_1XRTT = 109,
        CELLULAR_EHRPD = 110,
        CELLULAR_LTE = 111,
        CELLULAR_HSPAP = 112,
    }
}

constants! {
    pub enum ClientPayloadConnectReason {
        PUSH = 0,
        USER_ACTIVATED = 1,
        SCHEDULED = 2,
        ERROR_RECONNECT = 3,
        NETWORK_SWITCH = 4,
        PING_RECONNECT = 5,
        UNKNOWN = 6,
    }
}

constants! {
    pub enum ClientPayloadAccountType {
        DEFAULT = 0,
        GUEST = 1,
    }
}

constants! {
    pub enum ClientPayloadUserAgentPlatform {
        ANDROID = 0,
        IOS = 1,
        WINDOWS_PHONE = 2,
        BLACKBERRY = 3,
        BLACKBERRYX = 4,
        S40 = 5,
        S60 = 6,
        PYTHON_CLIENT = 7,
        TIZEN = 8,
        ENTERPRISE = 9,
        SMB_ANDROID = 10,
        KAIOS = 11,
        SMB_IOS = 12,
        WINDOWS = 13,
        WEB = 14,
        PORTAL = 15,
        GREEN_ANDROID = 16,
        GREEN_IPHONE = 17,
        BLUE_ANDROID = 18,
        BLUE_IPHONE = 19,
        FBLITE_ANDROID = 20,
        MLITE_ANDROID = 21,
        IGLITE_ANDROID = 22,
        PAGE = 23,
        MACOS = 24,
        OCULUS_MSG = 25,
        OCULUS_CALL = 26,
        MILAN = 27,
        CAPI = 28,
        WEAROS = 29,
        ARDEVICE = 30,
        VRDEVICE = 31,
        BLUE_WEB = 32,
        IPAD = 33,
        TEST = 34,
        SMART_GLASSES = 35,
        BLUE_VR = 36,
        AR_WRIST = 37,
        WAIL = 38,
        WORK_ANDROID = 39,
        WORK_IOS = 40,
        AUTOMOTIVE = 41,
        WAIL_ALEXA = 42,
        WAIL_WAI = 43,
        WAIL_WINDOWS = 44,
    }
}

constants! {
    pub enum ClientPayloadUserAgentReleaseChannel {
        RELEASE = 0,
        BETA = 1,
        ALPHA = 2,
        DEBUG = 3,
    }
}

constants! {
    pub enum ClientPayloadUserAgentDeviceType {
        PHONE = 0,
        TABLET = 1,
        DESKTOP = 2,
        WEARABLE = 3,
        VR = 4,
        SMART_DISPLAY = 5,
        SMART_SPEAKER = 6,
        AGENT = 7,
    }
}

constants! {
    pub enum ClientPayloadWebInfoWebSubPlatform {
        WEB_BROWSER = 0,
        APP_STORE = 1,
        WIN_STORE = 2,
        DARWIN = 3,
        WIN32 = 4,
        WIN_HYBRID = 5,
    }
}

message! {
    pub struct HandshakeMessage {
        2 => client_hello: Option<Box<HandshakeMessageClientHello>>,
        3 => server_hello: Option<Box<HandshakeMessageServerHello>>,
        4 => client_finish: Option<Box<HandshakeMessageClientFinish>>,
    }
}

message! {
    pub struct ClientPayload {
        1 => username: Option<u64>,
        3 => passive: Option<bool>,
        5 => user_agent: Option<Box<ClientPayloadUserAgent>>,
        6 => web_info: Option<Box<ClientPayloadWebInfo>>,
        7 => push_name: Option<String>,
        12 => connect_type: Option<i32>,
        13 => connect_reason: Option<i32>,
        18 => device: Option<u32>,
        19 => device_pairing_data: Option<Box<ClientPayloadDevicePairingRegistrationData>>,
        24 => lc: Option<i32>,
        33 => pull: Option<bool>,
        41 => lid_db_migrated: Option<bool>,
        42 => account_type: Option<i32>,
    }
}

message! {
    pub struct HandshakeMessageClientHello {
        1 => ephemeral: Option<Vec<u8>>,
        2 => static_: Option<Vec<u8>>,
        3 => payload: Option<Vec<u8>>,
    }
}

message! {
    pub struct HandshakeMessageServerHello {
        1 => ephemeral: Option<Vec<u8>>,
        2 => static_: Option<Vec<u8>>,
        3 => payload: Option<Vec<u8>>,
    }
}

message! {
    pub struct HandshakeMessageClientFinish {
        1 => static_: Option<Vec<u8>>,
        2 => payload: Option<Vec<u8>>,
    }
}

message! {
    pub struct ClientPayloadUserAgent {
        1 => platform: Option<i32>,
        2 => app_version: Option<Box<ClientPayloadUserAgentAppVersion>>,
        3 => mcc: Option<String>,
        4 => mnc: Option<String>,
        5 => os_version: Option<String>,
        6 => manufacturer: Option<String>,
        7 => device: Option<String>,
        8 => os_build_number: Option<String>,
        10 => release_channel: Option<i32>,
        11 => locale_language_iso6391: Option<String>,
        12 => locale_country_iso31661_alpha2: Option<String>,
        15 => device_type: Option<i32>,
    }
}

message! {
    pub struct ClientPayloadWebInfo {
        1 => ref_token: Option<String>,
        2 => version: Option<String>,
        4 => web_sub_platform: Option<i32>,
        5 => browser: Option<String>,
        6 => browser_version: Option<String>,
    }
}

message! {
    pub struct ClientPayloadDevicePairingRegistrationData {
        1 => e_regid: Option<Vec<u8>>,
        2 => e_keytype: Option<Vec<u8>>,
        3 => e_ident: Option<Vec<u8>>,
        4 => e_skey_id: Option<Vec<u8>>,
        5 => e_skey_val: Option<Vec<u8>>,
        6 => e_skey_sig: Option<Vec<u8>>,
        7 => build_hash: Option<Vec<u8>>,
        8 => device_props: Option<Vec<u8>>,
    }
}

message! {
    pub struct ClientPayloadUserAgentAppVersion {
        1 => primary: Option<u32>,
        2 => secondary: Option<u32>,
        3 => tertiary: Option<u32>,
    }
}
