//! What a message says, as the app draws it.

use crate::proto::e2e::{
    AIRichResponseMessage, ContextInfo, ContextInfoPairedMediaType as Paired, DocumentMessage, ImageMessage,
    InteractiveMessage, Message, MessageAssociationAssociationType as Association, MessageContextInfo,
    PinInChatMessageType, PollCreationMessage, TemplateMessageHydratedFourRowTemplate, VideoMessage,
};
use crate::proto::web::{WebMessageInfo, WebMessageInfoStubType as Stub};

use crate::bridge::calls;
use crate::bridge::json::Value;
use crate::bridge::json::obj;
use crate::bridge::model::Media;

const MAX_POLL_OPTIONS: usize = 12;
const MAX_CARD_BUTTONS: usize = 10;

#[derive(Default)]
pub struct Content {
    pub kind: &'static str,
    pub text: String,
    pub x: Value,
    pub thumb: Option<Vec<u8>>,
    pub card: Value,
    pub media: Option<(Media, Box<Message>)>,
}

impl Content {
    fn new(kind: &'static str, text: &Option<String>) -> Self {
        Self { kind, text: text.clone().unwrap_or_default(), ..Self::default() }
    }

    fn with(mut self, x: Value) -> Self {
        self.x = x;
        self
    }

    fn picture(mut self, thumb: &Option<Vec<u8>>) -> Self {
        self.thumb = thumb.clone().filter(|thumb| !thumb.is_empty());
        self
    }
}

fn text(text: &Option<String>) -> &str {
    text.as_deref().unwrap_or("")
}

fn association(info: &Option<Box<MessageContextInfo>>) -> i32 {
    info.as_ref().and_then(|info| info.message_association.as_ref()?.association_type).unwrap_or(0)
}

/// The second copy that comes with a photo or video in HD, a motion photo or the cover of an event.
fn extra_copy(message: &Message, child: &Message) -> bool {
    let kind = match association(&child.message_context_info) {
        0 => association(&message.message_context_info),
        kind => kind,
    };
    let paired = child.context_info().and_then(|context| context.paired_media_type).unwrap_or(0);
    matches!(
        kind,
        Association::HD_IMAGE_DUAL_UPLOAD
            | Association::HD_VIDEO_DUAL_UPLOAD
            | Association::HEVC_VIDEO_DUAL_UPLOAD
            | Association::AV1_VIDEO_DUAL_UPLOAD
            | Association::MOTION_PHOTO
            | Association::EVENT_COVER_IMAGE
    ) || matches!(
        paired,
        Paired::HD_IMAGE_CHILD
            | Paired::HD_VIDEO_CHILD
            | Paired::HEVC_VIDEO_CHILD
            | Paired::AV1_VIDEO_CHILD
            | Paired::MOTION_PHOTO_CHILD
    )
}

pub fn copy_follows(context: Option<&ContextInfo>) -> bool {
    matches!(
        context.and_then(|context| context.paired_media_type).unwrap_or(0),
        Paired::SD_IMAGE_PARENT
            | Paired::SD_VIDEO_PARENT
            | Paired::HEVC_VIDEO_PARENT
            | Paired::AV1_VIDEO_PARENT
            | Paired::MOTION_PHOTO_PARENT
    )
}

/// `None` for what is not shown as a message: reactions, keys, votes, protocol messages.
pub fn content_of(message: &Message, hide_copies: bool) -> Option<Content> {
    if let Some(child) = message.associated_child_message.as_ref().and_then(|child| child.message.as_ref())
        && extra_copy(message, child)
    {
        return None;
    }
    if let Some(image) = &message.image_message
        && message.associated_child_message.is_none()
        && hide_copies
    {
        let association = message.message_context_info.as_ref().and_then(|info| info.message_association.as_ref());
        let parent =
            association.and_then(|association| association.parent_message_key.as_ref()?.id.as_deref()).unwrap_or("");
        let hd =
            association.and_then(|association| association.association_type) == Some(Association::HD_IMAGE_DUAL_UPLOAD);
        if image.context_info.as_ref().and_then(|context| context.paired_media_type) == Some(Paired::HD_IMAGE_CHILD)
            || (hd && !parent.is_empty())
        {
            return None;
        }
    }
    let mut content = shown(message, hide_copies)?;
    if content.media.is_none() {
        content.media = media_of(message);
    }
    Some(content)
}

fn shown(m: &Message, hide_copies: bool) -> Option<Content> {
    if let Some(card) = card_of(m) {
        return Some(card);
    }
    if m.conversation.as_ref().is_some_and(|text| !text.is_empty()) {
        return Some(Content::new("text", &m.conversation));
    }
    if let Some(x) = &m.extended_text_message {
        let content = Content::new("text", &x.text);
        if text(&x.title).is_empty() && text(&x.description).is_empty() {
            return Some(content);
        }
        let url = Some(web_url(text(&x.matched_text)))
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| first_url(text(&x.text)));
        return Some(
            content
                .picture(&x.jpeg_thumbnail)
                .with(obj! {"link": obj! {"url": url, "title": text(&x.title), "desc": text(&x.description)}}),
        );
    }
    if let Some(x) = &m.image_message {
        return Some(Content::new("image", &x.caption));
    }
    if let Some(x) = &m.video_message {
        return Some(Content::new(if x.gif_playback == Some(true) { "gif" } else { "video" }, &x.caption));
    }
    if m.ptv_message.is_some() {
        return Some(Content::new("ptv", &None));
    }
    if let Some(x) = &m.audio_message {
        return Some(Content::new(if x.ptt == Some(true) { "ptt" } else { "audio" }, &None));
    }
    if let Some(x) = &m.document_message {
        return Some(Content::new("document", &x.caption));
    }
    if m.sticker_message.is_some() {
        return Some(Content::new("sticker", &None));
    }
    if let Some(x) = &m.location_message {
        let kind = if x.is_live == Some(true) { "live_location" } else { "location" };
        return Some(Content::new(kind, &x.comment).picture(&x.jpeg_thumbnail).with(obj! {"loc": obj! {
            "lat": coordinate(x.degrees_latitude, 90.0), "lon": coordinate(x.degrees_longitude, 180.0),
            "name": text(&x.name), "addr": text(&x.address), "url": web_url(text(&x.url)),
        }}));
    }
    if let Some(x) = &m.live_location_message {
        return Some(Content::new("live_location", &x.caption).picture(&x.jpeg_thumbnail).with(obj! {"loc": obj! {
            "lat": coordinate(x.degrees_latitude, 90.0), "lon": coordinate(x.degrees_longitude, 180.0),
        }}));
    }
    if let Some(x) = &m.contact_message {
        return Some(
            Content::new("contact", &None).with(obj! {"contacts": vec![vcard(text(&x.display_name), text(&x.vcard))]}),
        );
    }
    if let Some(x) = &m.contacts_array_message {
        let list: Vec<Value> =
            x.contacts.iter().map(|contact| vcard(text(&contact.display_name), text(&contact.vcard))).collect();
        return Some(Content::new("contact", &x.display_name).with(obj! {"contacts": list}));
    }
    if let Some(x) = poll_of(m) {
        let options: Vec<&str> =
            x.options.iter().take(MAX_POLL_OPTIONS).map(|option| text(&option.option_name)).collect();
        let poll = obj! {"options": options, "multi": x.selectable_options_count != Some(1)};
        return Some(Content::new("poll", &x.name).with(obj! {"poll": poll}));
    }
    if let Some(x) = &m.event_message {
        let mut event = obj! {
            "name": text(&x.name), "desc": text(&x.description), "start": x.start_time.unwrap_or(0), "end": x.end_time.unwrap_or(0),
            "canceled": x.is_canceled.unwrap_or(false),
        };
        if let Some(place) = &x.location {
            event.put("place", text(&place.name));
        }
        return Some(Content::new("event", &x.name).with(obj! {"event": event}));
    }
    if let Some(x) = &m.group_invite_message {
        return Some(Content::new("invite", &x.caption).picture(&x.jpeg_thumbnail).with(obj! {"invite": obj! {
            "group": text(&x.group_name), "jid": text(&x.group_jid), "code": text(&x.invite_code),
        }}));
    }
    if let Some(x) = &m.call_log_messsage {
        return Some(Content::new("call", &None).with(obj! {"call": &calls::from_message(x)}));
    }
    if let Some(x) = &m.pin_in_chat_message {
        let kind = if x.type_ == Some(PinInChatMessageType::PIN_FOR_ALL) { "pin" } else { "unpin" };
        return Some(Content::new("system", &None).with(obj! {"sys": obj! {"type": kind}}));
    }
    let picked = [
        m.template_button_reply_message.as_ref().and_then(|x| x.selected_display_text.clone()),
        m.buttons_response_message.as_ref().and_then(|x| x.selected_display_text.clone()),
        m.list_response_message.as_ref().and_then(|x| x.title.clone()),
        m.interactive_response_message.as_ref().and_then(|x| x.body.as_ref()?.text.clone()),
        m.rich_response_message.as_ref().map(|x| rich_text(x)),
    ];
    if let Some(picked) = picked.into_iter().flatten().find(|picked| !picked.is_empty()) {
        return Some(Content::new("text", &Some(picked)));
    }
    if m.placeholder_message.is_some() {
        return Some(Content::new(if hide_copies { "otp" } else { "placeholder" }, &None));
    }
    let signal = m.reaction_message.is_some()
        || m.enc_reaction_message.is_some()
        || m.protocol_message.is_some()
        || m.poll_update_message.is_some()
        || m.sender_key_distribution_message.is_some()
        || m.keep_in_chat_message.is_some()
        || m.album_message.is_some()
        || m.enc_event_response_message.is_some()
        || m.sticker_sync_rmr_message.is_some()
        || m.secret_encrypted_message.is_some()
        || m.is_empty();
    (!signal).then(|| Content::new("unsupported", &None))
}

pub fn media_of(message: &Message) -> Option<(Media, Box<Message>)> {
    let media = |kind: &str, mime: &Option<String>| Media {
        kind: kind.to_owned(),
        mime: text(mime).to_owned(),
        ..Media::default()
    };
    let mut part = Box::<Message>::default();
    let found = if let Some(x) = &message.audio_message {
        part.audio_message = Some(x.clone());
        Media { seconds: x.seconds.unwrap_or(0), ptt: x.ptt == Some(true), ..media("audio", &x.mimetype) }
    } else if let Some(x) = &message.image_message {
        part.image_message = Some(x.clone());
        media("image", &x.mimetype)
    } else if let Some(x) = &message.video_message {
        part.video_message = Some(x.clone());
        Media { seconds: x.seconds.unwrap_or(0), ..media("video", &x.mimetype) }
    } else if let Some(x) = &message.ptv_message {
        part.ptv_message = Some(x.clone());
        Media { seconds: x.seconds.unwrap_or(0), ..media("ptv", &x.mimetype) }
    } else if let Some(x) = &message.document_message {
        part.document_message = Some(x.clone());
        media("document", &x.mimetype)
    } else if let Some(x) = &message.sticker_message {
        part.sticker_message = Some(x.clone());
        media("sticker", &x.mimetype)
    } else {
        return None;
    };
    Some((found, part))
}

/// The context slot of the kinds that the bridge sends.
pub fn context_slot(message: &mut Message) -> Option<&mut Option<Box<ContextInfo>>> {
    if let Some(x) = &mut message.extended_text_message {
        Some(&mut x.context_info)
    } else if let Some(x) = &mut message.image_message {
        Some(&mut x.context_info)
    } else if let Some(x) = &mut message.video_message {
        Some(&mut x.context_info)
    } else if let Some(x) = &mut message.ptv_message {
        Some(&mut x.context_info)
    } else if let Some(x) = &mut message.audio_message {
        Some(&mut x.context_info)
    } else if let Some(x) = &mut message.document_message {
        Some(&mut x.context_info)
    } else if let Some(x) = &mut message.sticker_message {
        Some(&mut x.context_info)
    } else {
        None
    }
}

fn collect_text(value: &Value, parts: &mut Vec<String>) {
    match value {
        Value::Arr(items) => items.iter().for_each(|item| collect_text(item, parts)),
        Value::Obj(fields) => {
            if let Some(text) = value.get("text").and_then(Value::as_str).filter(|text| !text.trim().is_empty()) {
                parts.push(text.to_owned());
            }
            let mut fields: Vec<_> = fields.iter().filter(|(key, _)| key != "text").collect();
            fields.sort_by(|(left, _), (right, _)| left.cmp(right));
            fields.iter().for_each(|(_, value)| collect_text(value, parts));
        }
        _ => {}
    }
}

fn rich_text(answer: &AIRichResponseMessage) -> String {
    let mut parts = Vec::new();
    if let Some(data) =
        answer.unified_response.as_ref().and_then(|unified| std::str::from_utf8(unified.data.as_deref()?).ok())
    {
        collect_text(&Value::parse(data).unwrap_or_default(), &mut parts);
    }
    if parts.is_empty() {
        for part in &answer.submessages {
            parts.extend(part.message_text.clone().filter(|text| !text.is_empty()));
            for block in part.code_metadata.iter().flat_map(|code| &code.code_blocks) {
                parts.extend(
                    block.code_content.as_ref().filter(|code| !code.is_empty()).map(|code| format!("```{code}```")),
                );
            }
        }
    }
    parts.join("\n\n").replace("**", "*")
}

fn poll_of(m: &Message) -> Option<&PollCreationMessage> {
    [
        &m.poll_creation_message,
        &m.poll_creation_message_v2,
        &m.poll_creation_message_v3,
        &m.poll_creation_message_v5,
        &m.poll_creation_message_v6,
    ]
    .into_iter()
    .find_map(|poll| poll.as_deref())
}

fn is_web(url: &str) -> bool {
    let start = |scheme: &str| url.get(..scheme.len()).is_some_and(|start| start.eq_ignore_ascii_case(scheme));
    start("https://") || start("http://")
}

/// Another scheme could give a file or a command to the program that opens links.
pub fn web_url(url: &str) -> String {
    let url = url.trim();
    if is_web(url) { url.to_owned() } else { String::new() }
}

pub fn first_url(text: &str) -> String {
    text.split_whitespace()
        .find(|word| word.starts_with("http://") || word.starts_with("https://"))
        .map(|word| word.trim_end_matches(['.', ',', ';', ':', '!', '?', ')']).to_owned())
        .unwrap_or_default()
}

fn vcard(name: &str, card: &str) -> Value {
    let phones: Vec<Value> = card
        .lines()
        .filter_map(|line| {
            let upper = line.to_ascii_uppercase();
            if !upper.starts_with("TEL") && !upper.contains(".TEL") {
                return None;
            }
            let (_, number) = line.rsplit_once(':')?;
            let id = upper.find("WAID=").map(|at| line[at + 5..].split([';', ':']).next().unwrap_or(""));
            Some(obj! {"number": number.trim(), "wa"?: id})
        })
        .collect();
    obj! {"name": name, "phones": phones}
}

fn coordinate(value: Option<f64>, limit: f64) -> Value {
    let value = value.unwrap_or(0.0);
    if value.is_finite() && value.abs() <= limit { Value::Float(value) } else { Value::Null }
}

/// A history message without content: a notice in the chat, and the people that it names.
pub fn stub_of(web: &WebMessageInfo) -> Option<(Content, Vec<String>)> {
    let params = &web.message_stub_parameters;
    let stub = web.message_stub_type.unwrap_or(0);
    let kind = match stub {
        Stub::GROUP_CREATE => "group_create",
        Stub::GROUP_CHANGE_SUBJECT => "group_subject",
        Stub::GROUP_CHANGE_ICON => "group_icon",
        Stub::GROUP_CHANGE_DESCRIPTION => "group_description",
        Stub::GROUP_CHANGE_RESTRICT => "group_restrict",
        Stub::GROUP_CHANGE_ANNOUNCE => "group_announce",
        Stub::GROUP_PARTICIPANT_ADD => "group_add",
        Stub::GROUP_PARTICIPANT_REMOVE => "group_remove",
        Stub::GROUP_PARTICIPANT_LEAVE => "group_leave",
        Stub::GROUP_PARTICIPANT_INVITE | Stub::GROUP_PARTICIPANT_ACCEPT | Stub::GROUP_PARTICIPANT_LINKED_GROUP_JOIN => {
            "group_join"
        }
        Stub::GROUP_PARTICIPANT_PROMOTE => "group_promote",
        Stub::GROUP_PARTICIPANT_DEMOTE => "group_demote",
        Stub::GROUP_PARTICIPANT_CHANGE_NUMBER | Stub::INDIVIDUAL_CHANGE_NUMBER => "change_number",
        Stub::CHANGE_EPHEMERAL_SETTING => "ephemeral",
        Stub::E2E_IDENTITY_CHANGED => "security_code",
        Stub::CALL_MISSED_VOICE
        | Stub::CALL_MISSED_VIDEO
        | Stub::CALL_MISSED_GROUP_VOICE
        | Stub::CALL_MISSED_GROUP_VIDEO => {
            let call = calls::Call {
                video: matches!(stub, Stub::CALL_MISSED_VIDEO | Stub::CALL_MISSED_GROUP_VIDEO),
                group: matches!(stub, Stub::CALL_MISSED_GROUP_VOICE | Stub::CALL_MISSED_GROUP_VIDEO),
                outcome: "missed".to_owned(),
                phone: true,
                ..calls::Call::default()
            };
            return Some((Content::new("call", &None).with(obj! {"call": &call}), Vec::new()));
        }
        Stub::REVOKE | Stub::ADMIN_REVOKE => return Some((Content::new("revoked", &None), Vec::new())),
        Stub::CIPHERTEXT => return Some((Content::new("placeholder", &None), Vec::new())),
        _ => return None,
    };
    let mut sys = obj! {"type": kind};
    let mut people = Vec::new();
    match (kind, params.first()) {
        ("group_subject" | "group_description" | "ephemeral" | "group_create", Some(value)) => sys.put("value", value),
        ("group_restrict" | "group_announce", Some(value)) => sys.put("value", value == "on"),
        (
            "group_subject" | "group_description" | "ephemeral" | "group_create" | "group_restrict" | "group_announce",
            None,
        ) => {}
        _ => people.clone_from(params),
    }
    Some((Content::new("system", &None).with(obj! {"sys": sys}), people))
}

#[derive(Default)]
struct Card {
    title: String,
    body: String,
    footer: String,
    buttons: Vec<Value>,
    header: Option<Box<Message>>,
}

impl Card {
    fn new(title: &Option<String>, body: &Option<String>, footer: &Option<String>) -> Self {
        let clean = |part: &Option<String>| text(part).trim().to_owned();
        Self { title: clean(title), body: clean(body), footer: clean(footer), ..Self::default() }
    }

    fn header(
        mut self,
        image: &Option<Box<ImageMessage>>,
        video: &Option<Box<VideoMessage>>,
        document: &Option<Box<DocumentMessage>>,
    ) -> Self {
        let header = Message {
            image_message: image.clone(),
            video_message: video.clone().filter(|_| image.is_none()),
            document_message: document.clone().filter(|_| image.is_none() && video.is_none()),
            ..Message::default()
        };
        self.header = (!header.is_empty()).then(|| Box::new(header));
        self
    }

    fn add(&mut self, label: &str, url: &str, kind: &str) {
        if !label.trim().is_empty() && self.buttons.len() < MAX_CARD_BUTTONS {
            self.buttons.push(obj! {"text": label.trim(), "url"?: web_url(url), "kind": kind});
        }
    }

    fn add_flow(&mut self, name: &Option<String>, params: &Option<String>) {
        let params = Value::parse(text(params)).unwrap_or_default();
        let label = Some(params.str("display_text")).filter(|label| !label.is_empty()).unwrap_or(params.str("title"));
        let kind = match text(name) {
            "cta_url" => "url",
            "cta_call" => "call",
            "cta_copy" => "copy",
            "single_select" => "list",
            _ => "reply",
        };
        self.add(label, if kind == "url" { params.str("url") } else { "" }, kind);
    }

    fn content(mut self) -> Option<Content> {
        if self.body.is_empty() {
            self.body = std::mem::take(&mut self.title);
        }
        if self.body.is_empty() && self.header.is_none() && self.buttons.is_empty() {
            return None;
        }
        Some(Content {
            kind: "card",
            text: self.body,
            card: obj! {"title"?: self.title, "footer"?: self.footer, "buttons"?: self.buttons},
            media: self.header.and_then(|header| media_of(&header)),
            ..Content::default()
        })
    }
}

fn card_of(m: &Message) -> Option<Content> {
    if let Some(template) = &m.template_message {
        return match (
            template.hydrated_template.as_ref().or(template.hydrated_four_row_template.as_ref()),
            &template.interactive_message_template,
        ) {
            (Some(template), _) => hydrated(template),
            (None, Some(template)) => interactive(template),
            _ => None,
        };
    }
    if let Some(message) = &m.interactive_message {
        return interactive(message);
    }
    if let Some(x) = &m.buttons_message {
        let mut card = Card::new(&x.text, &x.content_text, &x.footer_text).header(
            &x.image_message,
            &x.video_message,
            &x.document_message,
        );
        for button in &x.buttons {
            match &button.native_flow_info {
                Some(flow) => card.add_flow(&flow.name, &flow.params_json),
                None => card.add(
                    button.button_text.as_ref().map(|label| text(&label.display_text)).unwrap_or(""),
                    "",
                    "reply",
                ),
            }
        }
        return card.content();
    }
    let list = m.list_message.as_ref()?;
    let mut card = Card::new(&list.title, &list.description, &list.footer_text);
    card.add(text(&list.button_text), "", "list");
    card.content()
}

fn hydrated(x: &TemplateMessageHydratedFourRowTemplate) -> Option<Content> {
    let mut card = Card::new(&x.hydrated_title_text, &x.hydrated_content_text, &x.hydrated_footer_text).header(
        &x.image_message,
        &x.video_message,
        &x.document_message,
    );
    for button in &x.hydrated_buttons {
        if let Some(button) = &button.url_button {
            card.add(text(&button.display_text), text(&button.url), "url");
        } else if let Some(button) = &button.call_button {
            card.add(text(&button.display_text), "", "call");
        } else if let Some(button) = &button.quick_reply_button {
            card.add(text(&button.display_text), "", "reply");
        }
    }
    card.content()
}

fn interactive(mut x: &InteractiveMessage) -> Option<Content> {
    let body = |x: &InteractiveMessage| x.body.as_ref().and_then(|body| body.text.clone());
    while body(x).is_none_or(|body| body.is_empty()) {
        match x.carousel_message.as_ref().and_then(|carousel| carousel.cards.first()) {
            Some(first) => x = first,
            None => break,
        }
    }
    let header = x.header.as_deref().cloned().unwrap_or_default();
    let mut card = Card::new(&header.title, &body(x), &x.footer.as_ref().and_then(|footer| footer.text.clone()))
        .header(&header.image_message, &header.video_message, &header.document_message);
    for button in x.native_flow_message.iter().flat_map(|flow| &flow.buttons) {
        card.add_flow(&button.name, &button.button_params_json);
    }
    card.content()
}
