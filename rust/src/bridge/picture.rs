//! What a picture is, from its header. The apps decode them, so nothing is decoded here.

use std::fs::File;
use std::io::Read as _;
use std::path::Path;

use crate::bridge::files;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Jpeg,
    Png,
    Gif,
    Webp,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Self::Jpeg => "jpeg",
            Self::Png => "png",
            Self::Gif => "gif",
            Self::Webp => "webp",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
        }
    }

    /// Qt picks its decoder by the suffix first: it must be the format that was checked.
    fn matches(self, path: &Path) -> bool {
        let suffix = path.extension().and_then(|suffix| suffix.to_str()).unwrap_or("").to_ascii_lowercase();
        match self {
            Self::Jpeg => suffix == "jpg" || suffix == "jpeg",
            _ => suffix == self.name(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Header {
    pub format: Format,
    pub width: u32,
    pub height: u32,
}

pub fn header(data: &[u8]) -> Option<Header> {
    let big = |at: usize| Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?));
    let little = |at: usize| Some(u32::from(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?)));
    if data.starts_with(b"\x89PNG\r\n\x1a\n") && data.get(12..16)? == b"IHDR" {
        return Some(Header { format: Format::Png, width: big(16)?, height: big(20)? });
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return Some(Header { format: Format::Gif, width: little(6)?, height: little(8)? });
    }
    if data.starts_with(b"RIFF") && data.get(8..12)? == b"WEBP" {
        let wide = |at: usize| Some(1 + little(at)? + (u32::from(*data.get(at + 2)?) << 16));
        let (width, height) = match data.get(12..16)? {
            b"VP8X" => (wide(24)?, wide(27)?),
            b"VP8 " if data.get(23..26)? == [0x9d, 1, 0x2a] => (little(26)? & 0x3fff, little(28)? & 0x3fff),
            b"VP8L" if *data.get(20)? == 0x2f => {
                let bits = little(21)? | little(23)? << 16;
                (1 + (bits & 0x3fff), 1 + (bits >> 14 & 0x3fff))
            }
            _ => return None,
        };
        return Some(Header { format: Format::Webp, width, height });
    }
    if !data.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut at = 2;
    loop {
        while *data.get(at)? != 0xff {
            at += 1;
        }
        while *data.get(at)? == 0xff {
            at += 1;
        }
        let marker = data[at];
        at += 1;
        match marker {
            0 | 1 | 0xd0..=0xd8 => continue,
            0xd9 | 0xda => return None,
            _ => {}
        }
        let length = usize::from(*data.get(at)?) << 8 | usize::from(*data.get(at + 1)?);
        if (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            let side = |from: usize| Some(u32::from(*data.get(from)?) << 8 | u32::from(*data.get(from + 1)?));
            return Some(Header { format: Format::Jpeg, width: side(at + 5)?, height: side(at + 3)? });
        }
        at += length.max(2);
    }
}

pub const MAX_PIXELS: u64 = 4096 * 4096;

#[derive(Clone, Copy)]
pub struct Rule {
    pub max_len: u64,
    pub max_pixels: u64,
    pub formats: &'static [Format],
    pub sticker: bool,
}

const ANY: &[Format] = &[Format::Jpeg, Format::Png, Format::Gif, Format::Webp];
pub const THUMB: Rule = Rule { max_len: 2 << 20, max_pixels: 1600 * 1600, formats: &[Format::Jpeg], sticker: false };
pub const PHOTO: Rule = Rule { max_len: 32 << 20, max_pixels: MAX_PIXELS, formats: ANY, sticker: false };
pub const STICKER: Rule = Rule { max_len: 4 << 20, max_pixels: 1024 * 1024, formats: &[Format::Webp], sticker: true };
pub const AVATAR: Rule = Rule { max_len: 16 << 20, max_pixels: MAX_PIXELS, formats: &[Format::Jpeg], sticker: false };

const MAX_STICKER_FRAMES: usize = 500;
const MIN_STICKER_FRAME_MS: u32 = 20;
const HEAD: u64 = 256 << 10;

impl Rule {
    fn fits(&self, header: &Header) -> bool {
        header.width > 0
            && header.height > 0
            && u64::from(header.width) * u64::from(header.height) <= self.max_pixels
            && self.formats.contains(&header.format)
    }

    pub fn check(&self, data: &[u8]) -> Option<Header> {
        if data.is_empty() || data.len() as u64 > self.max_len {
            return None;
        }
        header(data).filter(|header| self.fits(header) && (!self.sticker || sticker_frames(data)))
    }

    /// The size of the picture on disk. Removes one that breaks the rule.
    pub fn cached(&self, path: &Path) -> Option<Header> {
        let mut file = File::open(path).ok()?;
        let details = file.metadata().ok();
        let good = (|| {
            let details = details.filter(|details| details.is_file() && details.len() <= self.max_len)?;
            let whole = self.sticker || details.len() <= HEAD;
            let mut data = Vec::with_capacity(details.len().min(if whole { self.max_len } else { HEAD }) as usize);
            (&mut file).take(if whole { self.max_len } else { HEAD }).read_to_end(&mut data).ok()?;
            let header = header(&data).or_else(|| {
                file.take(self.max_len).read_to_end(&mut data).ok()?;
                header(&data)
            })?;
            (self.fits(&header) && (!self.sticker || sticker_frames(&data)) && header.format.matches(path))
                .then_some(header)
        })();
        if good.is_none() {
            let _ = std::fs::remove_file(path);
        }
        good
    }

    /// Writes the picture for the app if it keeps the rule.
    pub fn save(&self, path: &Path, data: &[u8]) -> Option<Header> {
        let header = self.check(data).filter(|header| header.format.matches(path))?;
        files::write(path, &png_safe(data)).ok().map(|()| header)
    }
}

/// A thumbnail at the path: the one that is there, or this data.
pub fn save_thumb(path: &Path, data: &[u8]) -> bool {
    THUMB.cached(path).is_some() || THUMB.save(path, data).is_some()
}

fn sticker_frames(data: &[u8]) -> bool {
    let (mut frames, mut at) = (0, 12);
    while let Some(head) = data.get(at..at + 8) {
        let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        if size > data.len() {
            break;
        }
        if &head[..4] == b"ANMF" {
            frames += 1;
            let Some(time) = data.get(at + 20..at + 23).filter(|_| size >= 16 && frames <= MAX_STICKER_FRAMES) else {
                return false;
            };
            if u32::from_le_bytes([time[0], time[1], time[2], 0]) < MIN_STICKER_FRAME_MS {
                return false;
            }
        }
        at += 8 + size + (size & 1);
    }
    true
}

/// Compressed text and colour chunks of a PNG can grow to gigabytes in the decoder of the app.
pub fn png_safe(data: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    if !data.starts_with(SIGNATURE) {
        return data.into();
    }
    let mut safe = Vec::with_capacity(data.len());
    safe.extend_from_slice(SIGNATURE);
    let mut at = SIGNATURE.len();
    while let Some(head) = data.get(at..at + 8) {
        let end = at + 12 + u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let Some(chunk) = data.get(at..end) else { break };
        if !matches!(&head[4..], b"tEXt" | b"zTXt" | b"iTXt" | b"iCCP") {
            safe.extend_from_slice(chunk);
        }
        if &head[4..] == b"IEND" {
            break;
        }
        at = end;
    }
    safe.into()
}

/// What a bubble shows before the download: the size, and a small JPEG.
#[derive(Default)]
pub struct Still {
    pub width: u32,
    pub height: u32,
    pub thumb: Option<Vec<u8>>,
}

const DEMUXERS: &str = "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,image2,jpeg_pipe,png_pipe,webp_pipe,gif";

/// A smaller JPEG of a picture, or of the first frame of a video.
pub fn still(path: &Path, side: u32, video: bool) -> Still {
    let scale = format!("scale=w='min({side},iw)':h='min({side},ih)':force_original_aspect_ratio=decrease");
    let input = format!("file:{}", files::text(path));
    let mut args = vec![
        "-v",
        "error",
        "-nostdin",
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
        DEMUXERS,
        "-max_pixels",
        "32000000",
        "-i",
        &input,
    ];
    args.extend(["-frames:v", "1", "-vf"]);
    let output = |filter: &str, codec: &[&str], max: usize| {
        let mut args = args.clone();
        args.push(filter);
        args.extend(["-f", "image2pipe", "-vcodec"]);
        args.extend(codec);
        args.push("-");
        crate::bridge::process::run("ffmpeg", &args, None, max, std::time::Duration::from_secs(30)).ok()
    };
    let thumb = output(&scale, &["mjpeg", "-q:v", "6"], 1 << 20).filter(|thumb| header(thumb).is_some());
    let size =
        if video { output("null", &["mjpeg"], 32 << 20).and_then(|frame| header(&frame)) } else { file_header(path) };
    size.map_or(Still { thumb: None, ..Still::default() }, |size| Still {
        width: size.width,
        height: size.height,
        thumb,
    })
}

pub fn file_header(path: &Path) -> Option<Header> {
    let mut head = Vec::new();
    File::open(path).ok()?.take(1 << 20).read_to_end(&mut head).ok()?;
    header(&head)
}

const PICTURES: &str = "jpeg_pipe,png_pipe,webp_pipe,gif,bmp_pipe,tiff_pipe";

/// A picture of a common format, as a JPEG of at most `side`.
pub fn jpeg_of(data: &[u8], side: u32) -> Option<Vec<u8>> {
    if header(data).is_some_and(|header| u64::from(header.width) * u64::from(header.height) > MAX_PIXELS) {
        return None;
    }
    let scale = format!("scale=w='min({side},iw)':h='min({side},ih)':force_original_aspect_ratio=decrease");
    let args = [
        "-v",
        "error",
        "-protocol_whitelist",
        "fd,pipe",
        "-format_whitelist",
        PICTURES,
        "-max_pixels",
        "16777216",
        "-i",
        "-",
        "-frames:v",
        "1",
        "-vf",
        &scale,
        "-f",
        "image2pipe",
        "-vcodec",
        "mjpeg",
        "-q:v",
        "4",
        "-",
    ];
    crate::bridge::process::run("ffmpeg", &args, Some(data), 4 << 20, std::time::Duration::from_secs(20))
        .ok()
        .filter(|jpeg| header(jpeg).is_some())
}
