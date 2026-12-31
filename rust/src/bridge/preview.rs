//! Link previews: the large picture of a received link, and the page behind a link that is typed.

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::media::MediaType;
use crate::net::Trust;
use crate::net::http::{Cancel, Client, Options, Request, Url};
use crate::proto::e2e::{ExtendedTextMessage, Message};

use crate::bridge::content::web_url;
use crate::bridge::engine::Bridge;
use crate::bridge::event::Event;
use crate::bridge::files;
use crate::bridge::json::Value;
use crate::bridge::json::obj;
use crate::bridge::out::lock;
use crate::bridge::picture::{self, PHOTO, THUMB};
use crate::bridge::queue::Pool;
use crate::bridge::time::now;

const MAX_AGE: i64 = 30 * 24 * 3600;
const AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36 WhatsApp/2";
const MAX_KNOWN: usize = 256;

pub struct Previews {
    large: Pool,
    pages: Pool,
    waiting: Mutex<HashSet<PathBuf>>,
    known: Mutex<HashMap<String, Preview>>,
    client: OnceLock<Client>,
}

impl Default for Previews {
    fn default() -> Self {
        Self {
            large: Pool::new(2, 64),
            pages: Pool::new(2, 32),
            waiting: Mutex::default(),
            known: Mutex::default(),
            client: OnceLock::new(),
        }
    }
}

#[derive(Clone, Default)]
pub struct Preview {
    pub url: String,
    title: String,
    desc: String,
    image: String,
    width: u32,
    height: u32,
}

/// The large picture of a link that goes out.
pub struct Large {
    data: Vec<u8>,
    width: u32,
    height: u32,
}

impl Preview {
    pub fn from_app(value: &Value) -> Option<Self> {
        let size = |key| u32::try_from(value.int(key)).unwrap_or(0);
        let text = |key| value.str(key).to_owned();
        (!value.str("url").is_empty()).then(|| Self {
            url: text("url"),
            title: text("title"),
            desc: text("desc"),
            image: text("image"),
            width: size("w"),
            height: size("h"),
        })
    }

    pub fn value(&self) -> Value {
        obj! {
            "url": &self.url, "title": &self.title, "desc": &self.desc, "image"?: &self.image, "w"?: self.width, "h"?: self.height,
        }
    }
}

/// Of the address that a connection really uses, so a name or a redirect cannot reach the local network.
pub fn is_public(address: IpAddr) -> bool {
    let public4 = |ip: Ipv4Addr| {
        let [a, b, c, _] = ip.octets();
        !(ip.is_private()
            || ip.is_loopback()
            || ip.is_link_local()
            || ip.is_multicast()
            || ip.is_documentation()
            || matches!((a, b, c), (0 | 240.., ..) | (100, 64..=127, _) | (192, 0, 0) | (198, 18 | 19, _)))
    };
    match address {
        IpAddr::V4(ip) => public4(ip),
        IpAddr::V6(ip) => {
            let part = ip.segments();
            let inner = Ipv4Addr::from((u32::from(part[6]) << 16) | u32::from(part[7]));
            if ip.to_ipv4_mapped().is_some() || part[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return public4(inner);
            }
            !(part[..6] == [0; 6]
                || ip.is_multicast()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || part[0] & 0xffc0 == 0xfec0
                || part[..3] == [0x64, 0xff9b, 1]
                || (part[0] == 0x2001 && (part[1] < 0x200 || part[1] == 0xdb8))
                || part[0] == 0x2002)
        }
    }
}

fn get(client: &Client, url: &str, max: usize, whole: bool, limit: Duration) -> Option<(Vec<u8>, String, Url)> {
    let headers = [("User-Agent", AGENT), ("Accept-Language", "pt-BR,pt;q=0.9,en;q=0.8")];
    let cancel = Cancel::after(limit);
    let mut answer = client.send(Request::get(Url::parse(&ascii_host(url)).ok()?, &headers), &cancel).ok()?;
    if answer.status >= 400 {
        return None;
    }
    let mut data = Vec::new();
    let length = answer.by_ref().take(max as u64 + u64::from(whole)).read_to_end(&mut data).ok()?;
    (length <= max)
        .then(|| (data, answer.header("content-type").unwrap_or("").to_ascii_lowercase(), answer.url.clone()))
}

/// The client takes only ASCII host names.
fn ascii_host(url: &str) -> String {
    let start = url.find("://").map_or(0, |at| at + 3);
    let end = url[start..].find(['/', '?', '#']).map_or(url.len(), |at| start + at);
    if url[start..end].is_ascii() {
        return url.to_owned();
    }
    let host: Vec<String> = url[start..end]
        .to_lowercase()
        .split('.')
        .map(|label| if label.is_ascii() { label.to_owned() } else { format!("xn--{}", punycode(label)) })
        .collect();
    format!("{}{}{}", &url[..start], host.join("."), &url[end..])
}

/// RFC 3492. The caller's label comes from a line of at most a few kilobytes, so nothing here overflows.
fn punycode(label: &str) -> String {
    let chars: Vec<u32> = label.chars().take(63).map(u32::from).collect();
    let mut out: String = label.chars().take(63).filter(char::is_ascii).collect();
    let basic = out.len() as u32;
    if basic > 0 {
        out.push('-');
    }
    let digit = |value: u32| char::from(if value < 26 { b'a' + value as u8 } else { b'0' + (value - 26) as u8 });
    let (mut next, mut delta, mut bias, mut done) = (128, 0u32, 72, basic);
    while done < chars.len() as u32 {
        let Some(point) = chars.iter().copied().filter(|char| *char >= next).min() else { break };
        delta += (point - next) * (done + 1);
        next = point;
        for char in &chars {
            if *char < next {
                delta += 1;
            }
            if *char != next {
                continue;
            }
            let (mut rest, mut step) = (delta, 36);
            loop {
                let limit = if step <= bias { 1 } else { (step - bias).min(26) };
                if rest < limit {
                    break;
                }
                out.push(digit(limit + (rest - limit) % (36 - limit)));
                rest = (rest - limit) / (36 - limit);
                step += 36;
            }
            out.push(digit(rest));
            let mut spread = if done == basic { delta / 700 } else { delta / 2 };
            spread += spread / (done + 1);
            let mut steps = 0;
            while spread > 455 {
                spread /= 35;
                steps += 36;
            }
            bias = steps + 36 * spread / (spread + 38);
            delta = 0;
            done += 1;
        }
        delta += 1;
        next += 1;
    }
    out
}

/// The names of U+00A0 to U+00FF, in order.
const LATIN: &str = "nbsp iexcl cent pound curren yen brvbar sect uml copy ordf laquo not shy reg macr deg plusmn sup2 sup3 acute micro para middot cedil sup1 ordm raquo frac14 frac12 frac34 iquest Agrave Aacute Acirc Atilde Auml Aring AElig Ccedil Egrave Eacute Ecirc Euml Igrave Iacute Icirc Iuml ETH Ntilde Ograve Oacute Ocirc Otilde Ouml times Oslash Ugrave Uacute Ucirc Uuml Yacute THORN szlig agrave aacute acirc atilde auml aring aelig ccedil egrave eacute ecirc euml igrave iacute icirc iuml eth ntilde ograve oacute ocirc otilde ouml divide oslash ugrave uacute ucirc uuml yacute thorn yuml";

fn entity(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16),
            None => number.parse(),
        };
        return code.ok().and_then(char::from_u32).filter(|char| *char != '\0');
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "ndash" => '–',
        "mdash" => '—',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "bull" => '•',
        "hellip" => '…',
        "euro" => '€',
        "trade" => '™',
        _ => return LATIN.split(' ').position(|known| known == name).and_then(|at| char::from_u32(0xa0 + at as u32)),
    })
}

fn clean(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        plain.push_str(&rest[..at]);
        rest = &rest[at..];
        let found =
            rest[1..].find(';').filter(|end| *end < 12).and_then(|end| Some((entity(&rest[1..=end])?, end + 2)));
        let (char, length) = found.unwrap_or(('&', 1));
        plain.push(char);
        rest = &rest[length..];
    }
    plain.push_str(rest);
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    match plain.char_indices().nth(300) {
        Some((at, _)) => plain[..at].to_owned() + "…",
        None => plain,
    }
}

/// `name="value"` pairs of a tag. Without quotes, as in the earlier program, an attribute does not count.
fn attributes(tag: &str) -> impl Iterator<Item = (String, &str)> {
    let mut rest = tag;
    std::iter::from_fn(move || {
        loop {
            let at = rest.find('=')?;
            let name = rest[..at]
                .trim_end()
                .rsplit(|char: char| !(char.is_ascii_alphabetic() || matches!(char, ':' | '_' | '-')))
                .next()?;
            let after = rest[at + 1..].trim_start();
            let Some(quote) = after.chars().next().filter(|char| matches!(char, '"' | '\'')) else {
                rest = after;
                continue;
            };
            let end = after[1..].find(quote)?;
            rest = &after[end + 2..];
            return Some((name.to_ascii_lowercase(), &after[1..=end]));
        }
    })
}

/// The end of a tag, past the `>` inside its quotes.
fn tag_end(text: &str) -> usize {
    let mut quote = None;
    for (at, byte) in text.bytes().enumerate() {
        match (quote, byte) {
            (None, b'>') => return at,
            (None, b'"' | b'\'') => quote = Some(byte),
            (Some(open), byte) if open == byte => quote = None,
            _ => {}
        }
    }
    text.find('>').unwrap_or(text.len())
}

struct Page {
    title: String,
    desc: String,
    image: String,
}

fn read_page(page: &str) -> Page {
    let lower = page.to_ascii_lowercase();
    let mut meta: HashMap<String, String> = HashMap::new();
    let mut from = 0;
    while let Some(at) = lower[from..].find("<meta").map(|at| from + at + 5) {
        let end = at + tag_end(&page[at..]);
        from = end;
        let (mut property, mut name, mut content) = ("", "", "");
        for (key, value) in attributes(&page[at..end]) {
            match key.as_str() {
                "property" => property = value,
                "name" => name = value,
                "content" => content = value,
                _ => {}
            }
        }
        let key = if property.is_empty() { name } else { property }.to_ascii_lowercase();
        let content = clean(content);
        if !key.is_empty() && !content.is_empty() {
            meta.entry(key).or_insert(content);
        }
    }
    let mut first = |keys: &[&str]| keys.iter().find_map(|key| meta.remove(*key)).unwrap_or_default();
    let mut title = first(&["og:title", "twitter:title"]);
    if title.is_empty()
        && let Some(at) = lower.find("<title")
        && let Some(start) = lower[at..].find('>').map(|open| at + open + 1)
        && let Some(end) = lower[start..].find("</title").map(|end| start + end)
    {
        title = clean(&page[start..end]);
    }
    Page {
        title,
        desc: first(&["og:description", "twitter:description", "description"]),
        image: first(&["og:image:secure_url", "og:image", "og:image:url", "twitter:image", "twitter:image:src"]),
    }
}

fn small_of(path: &Path) -> PathBuf {
    path.with_extension("small.jpg")
}

impl Bridge {
    pub fn large_link_picture(&'static self, chat: &str, id: &str, ts: i64, message: &Message) {
        let Some(link) = message.extended_text_message.as_deref() else { return };
        let ready = link.thumbnail_direct_path.as_ref().is_some_and(|path| !path.is_empty())
            && link.media_key.as_ref().is_some_and(|key| !key.is_empty());
        if !ready || now() - ts > MAX_AGE {
            return;
        }
        let path = self.thumb_file(chat, id, "link");
        if let Some(size) = THUMB.cached(&path) {
            self.set_link_picture(chat, id, &path, size.width, size.height);
            return;
        }
        if !lock(&self.previews.waiting).insert(path.clone()) {
            return;
        }
        let file = ExtendedTextMessage {
            thumbnail_direct_path: link.thumbnail_direct_path.clone(),
            thumbnail_sha256: link.thumbnail_sha256.clone(),
            thumbnail_enc_sha256: link.thumbnail_enc_sha256.clone(),
            media_key: link.media_key.clone(),
            ..ExtendedTextMessage::default()
        };
        let (chat, id, waiting) = (chat.to_owned(), id.to_owned(), path.clone());
        let taken = self.previews.large.offer(move || {
            self.fetch_link_picture(&chat, &id, &path, &file);
            lock(&self.previews.waiting).remove(&path);
        });
        if !taken {
            lock(&self.previews.waiting).remove(&waiting);
        }
    }

    fn fetch_link_picture(&'static self, chat: &str, id: &str, path: &Path, file: &ExtendedTextMessage) {
        if !self.live(chat, id) {
            return;
        }
        let data = match self.cli.download_with(file, THUMB.max_len, &Cancel::after(Duration::from_secs(45))) {
            Ok(data) => data,
            Err(error) => return log::warn!("link picture {id}: {error}"),
        };
        let _guard = lock(&self.media_mu);
        if !self.live(chat, id) {
            return;
        }
        let size = THUMB.save(path, &data);
        drop(_guard);
        if let Some(size) = size {
            self.set_link_picture(chat, id, path, size.width, size.height);
            self.emit_msg(chat, id);
        }
    }

    fn set_link_picture(&'static self, chat: &str, id: &str, path: &Path, width: u32, height: u32) {
        let stored =
            self.db.one("SELECT x FROM messages WHERE chat = ? AND id = ?", [chat, id], |row| row.get::<_, String>(0));
        let Some(mut x) = stored.and_then(|x| Value::parse(&x)) else { return };
        let Some(mut link) = x.get("link").cloned() else { return };
        link.put("image", files::text(path));
        link.put("w", width);
        link.put("h", height);
        x.put("link", link);
        self.db.exec("UPDATE messages SET x = ? WHERE chat = ? AND id = ?", [&x.to_string(), chat, id]);
    }

    pub fn link_preview(&'static self, url: String) {
        let asked = url.clone();
        let answer = move |url: &str, preview: Option<Preview>| {
            self.emit(&Event::Plain(
                "link_preview",
                obj! {"url": url, "preview"?: preview.map(|preview| preview.value())},
            ));
        };
        if web_url(&url).is_empty() || !self.previews.pages.offer(move || answer(&url, self.preview_of(&url))) {
            answer(&asked, None);
        }
    }

    pub fn known_preview(&'static self, url: &str) -> Option<Preview> {
        lock(&self.previews.known).get(url).cloned()
    }

    fn preview_of(&'static self, url: &str) -> Option<Preview> {
        if let Some(known) = self.known_preview(url) {
            return Some(known);
        }
        let client = self.previews.client.get_or_init(|| {
            let mut options = Options::new(Trust::WebPki);
            options.allow = Box::new(is_public);
            options.https_only = false;
            options.connect_timeout = Duration::from_secs(5);
            options.tls_timeout = Duration::from_secs(5);
            options.head_timeout = Duration::from_secs(5);
            Client::new(options)
        });
        let (page, kind, last) = get(client, url, 1 << 20, false, Duration::from_secs(10))?;
        if !kind.contains("html") {
            return None;
        }
        let Page { title, desc, image } = read_page(&String::from_utf8_lossy(&page));
        if title.is_empty() && desc.is_empty() {
            return None;
        }
        let mut preview = Preview { url: url.to_owned(), title, desc, ..Preview::default() };
        if let Some((path, size)) = join(&last, &image).and_then(|image| self.page_picture(client, &image)) {
            (preview.image, preview.width, preview.height) = (files::text(&path), size.width, size.height);
        }
        let mut known = lock(&self.previews.known);
        if known.len() >= MAX_KNOWN {
            known.clear();
        }
        known.insert(url.to_owned(), preview.clone());
        Some(preview)
    }

    fn page_picture(&'static self, client: &Client, url: &str) -> Option<(PathBuf, picture::Header)> {
        let (data, ..) = get(client, url, 8 << 20, true, Duration::from_secs(20))?;
        let hash = crate::crypto::sha256(&[url.as_bytes()]);
        let path = self.media_dir().join(format!("preview_{}.jpg", crate::bridge::model::hex(&hash[..12])));
        let large = picture::jpeg_of(&data, 1200)?;
        let size = PHOTO.check(&large).filter(|size| size.width >= 16 && size.height >= 16)?;
        files::write(&path, &large).ok()?;
        if let Some(small) = picture::jpeg_of(&large, 140) {
            let _ = files::write(&small_of(&path), &small);
        }
        Some((path, size))
    }

    /// The preview in the message that goes out, and in the row of this app.
    pub fn with_preview(
        &'static self,
        message: &mut ExtendedTextMessage,
        preview: Preview,
        chat: &str,
        id: &str,
    ) -> (Value, Option<Large>) {
        message.matched_text = Some(preview.url.clone());
        message.title = Some(preview.title.clone());
        message.description = Some(preview.desc.clone());
        message.preview_type = Some(0);
        let mut link = obj! {"url": &preview.url, "title": &preview.title, "desc": &preview.desc};
        let mut x = Value::Obj(Vec::new());
        let image = Path::new(&preview.image);
        let ours = image.parent() == Some(&self.media_dir())
            && image
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("preview_") && name.ends_with(".jpg"));
        let data = if ours { std::fs::read(image).ok().filter(|data| PHOTO.check(data).is_some()) } else { None };
        let large = data.map(|data| {
            if let Ok(small) = std::fs::read(small_of(image)) {
                let path = self.thumb_file(chat, id, "x");
                if picture::save_thumb(&path, &small) {
                    x.put("thumb", files::text(&path));
                }
                message.jpeg_thumbnail = Some(small);
            }
            let path = self.thumb_file(chat, id, "link");
            if files::write(&path, &data).is_ok() {
                link.put("image", files::text(&path));
                link.put("w", preview.width);
                link.put("h", preview.height);
            }
            Large { data, width: preview.width, height: preview.height }
        });
        x.put("link", link);
        (x, large)
    }

    pub fn upload_link_picture(&'static self, message: &mut ExtendedTextMessage, large: &Large) {
        let up = match self.cli.upload(&large.data, MediaType::LinkThumbnail, &Cancel::after(Duration::from_secs(30))) {
            Ok(up) => up,
            Err(error) => return log::warn!("link picture upload: {error}"),
        };
        message.thumbnail_direct_path = Some(up.direct_path);
        message.thumbnail_sha256 = Some(up.file_sha256.to_vec());
        message.thumbnail_enc_sha256 = Some(up.file_enc_sha256.to_vec());
        message.media_key = Some(up.media_key.to_vec());
        message.media_key_timestamp = Some(now());
        message.thumbnail_width = Some(large.width);
        message.thumbnail_height = Some(large.height);
    }
}

fn join(page: &Url, reference: &str) -> Option<String> {
    if reference.is_empty() {
        return None;
    }
    if !web_url(reference).is_empty() {
        return Some(reference.to_owned());
    }
    let url = page.join(reference).ok()?;
    let scheme = if url.is_secure() { "https" } else { "http" };
    Some(format!("{scheme}://{}:{}{}", url.host(), url.port(), url.target()))
}
