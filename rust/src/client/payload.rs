// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use super::Config;
use crate::crypto::{DJB_TYPE, md5};
use crate::proto::companion_reg::{DeviceProps, DevicePropsAppVersion, DevicePropsHistorySyncConfig};
use crate::proto::encode;
use crate::proto::wa6::{
    ClientPayload, ClientPayloadConnectReason, ClientPayloadConnectType, ClientPayloadDevicePairingRegistrationData,
    ClientPayloadUserAgent, ClientPayloadUserAgentAppVersion, ClientPayloadUserAgentPlatform,
    ClientPayloadUserAgentReleaseChannel, ClientPayloadWebInfo, ClientPayloadWebInfoWebSubPlatform,
};
use crate::store::Device;
use crate::{Error, Result};

/// The WhatsApp Web version this client claims to be. The server refuses old ones.
pub const WA_VERSION: [u32; 3] = [2, 3000, 1_060_380_832];

fn dotted([a, b, c]: [u32; 3]) -> String {
    format!("{a}.{b}.{c}")
}

fn base(system_version: &str) -> ClientPayload {
    let text = |text: &str| Some(text.to_owned());
    let [primary, secondary, tertiary] = WA_VERSION.map(Some);
    ClientPayload {
        user_agent: Some(Box::new(ClientPayloadUserAgent {
            platform: Some(ClientPayloadUserAgentPlatform::WEB),
            app_version: Some(Box::new(ClientPayloadUserAgentAppVersion {
                primary,
                secondary,
                tertiary,
                ..Default::default()
            })),
            mcc: text("000"),
            mnc: text("000"),
            os_version: text(system_version),
            manufacturer: text(""),
            device: text("Desktop"),
            os_build_number: text(system_version),
            release_channel: Some(ClientPayloadUserAgentReleaseChannel::RELEASE),
            locale_language_iso6391: text("en"),
            locale_country_iso31661_alpha2: text("US"),
            ..Default::default()
        })),
        web_info: Some(Box::new(ClientPayloadWebInfo {
            web_sub_platform: Some(ClientPayloadWebInfoWebSubPlatform::WEB_BROWSER),
            ..Default::default()
        })),
        connect_type: Some(ClientPayloadConnectType::WIFI_UNKNOWN),
        connect_reason: Some(ClientPayloadConnectReason::USER_ACTIVATED),
        ..Default::default()
    }
}

fn device_props(config: &Config) -> DeviceProps {
    let [primary, secondary, tertiary] = config.os_version.map(Some);
    DeviceProps {
        os: Some(config.os_name.clone()),
        version: Some(Box::new(DevicePropsAppVersion { primary, secondary, tertiary, ..Default::default() })),
        platform_type: Some(config.platform_type),
        require_full_sync: Some(config.require_full_sync),
        history_sync_config: Some(Box::new(DevicePropsHistorySyncConfig {
            storage_quota_mb: Some(10240),
            inline_initial_payload_in_e2_ee_msg: Some(true),
            support_call_log_history: Some(true),
            support_bot_user_agent_chat_history: Some(true),
            support_cag_reactions_and_polls: Some(true),
            support_biz_hosted_msg: Some(true),
            support_recent_sync_chunk_message_count_tuning: Some(true),
            support_hosted_group_msg: Some(true),
            support_fbid_bot_chat_history: Some(true),
            support_message_association: Some(true),
            support_group_history: Some(true),
            thumbnail_sync_days_limit: Some(60),
            support_manus_history: Some(true),
            support_hatch_history: Some(true),
            ..Default::default()
        })),
        ..Default::default()
    }
}

/// The encoded `ClientPayload` of the handshake: a login for a paired device, else a registration.
pub fn client_payload(device: &Device, config: &Config) -> Result<Vec<u8>> {
    payload_for(device, config, &dotted(config.os_version))
}

pub(crate) fn payload_for(device: &Device, config: &Config, system_version: &str) -> Result<Vec<u8>> {
    let mut payload = base(system_version);
    if let Some(jid) = &device.jid {
        payload.username = Some(jid.user.parse().map_err(|_| Error::InvalidArgument("device JID"))?);
        payload.device = Some(jid.device.into());
        payload.passive = Some(true);
        payload.pull = Some(true);
        payload.lid_db_migrated = Some(true);
        payload.lc = Some(1);
    } else {
        payload.device_pairing_data = Some(Box::new(ClientPayloadDevicePairingRegistrationData {
            e_regid: Some(device.registration_id.to_be_bytes().to_vec()),
            e_keytype: Some(vec![DJB_TYPE]),
            e_ident: Some(device.identity_key.public().to_vec()),
            e_skey_id: Some(device.signed_prekey.id.to_be_bytes()[1..].to_vec()),
            e_skey_val: Some(device.signed_prekey.pair.public().to_vec()),
            e_skey_sig: device.signed_prekey.signature.map(|signature| signature.to_vec()),
            build_hash: Some(md5(dotted(WA_VERSION).as_bytes()).to_vec()),
            device_props: Some(encode(&device_props(config))),
            ..Default::default()
        }));
        payload.passive = Some(false);
        payload.pull = Some(false);
    }
    Ok(encode(&payload))
}
