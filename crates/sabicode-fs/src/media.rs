//! Media classification, binary / large-file probing, zero-dependency image header inspection,
//! container/codec probing (`reference/vscode/src/vs/workbench/contrib/mediaPreview/common/mediaCodecs.ts`),
//! and optional `ffmpeg`/`ffprobe` fallback helpers.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Matches VS Code's `LARGE_FILE_OPTIMIZATIONS_MAX_SIZE` (20 MB). Above this size the editor
/// opens in Large File Mode (disabling TextMate highlighting, bracket AST, minimap, folding and wrap).
pub const LARGE_FILE_BYTES: u64 = 20 * 1024 * 1024;

/// Bytes read when probing whether an unknown-extension file is binary.
const BINARY_PROBE_BYTES: usize = 8192;

/// Image file extensions supported natively by GPUI (`image` + `resvg`).
pub const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "jpe", "webp", "gif", "bmp", "ico", "tif", "tiff", "svg", "tga", "qoi",
    "pbm", "pgm", "ppm", "pam", "hdr", "exr", "dds", "ff", "farbfeld", "avif",
];

/// Video file extensions supported natively in the webview or via optional `ffmpeg` remux/transcode.
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "webm", "mov", "ogv", "mkv", "avi", "flv", "wmv", "m2ts", "3gp", "mpg",
    "mpeg",
];

/// Audio file extensions supported natively in the webview or via optional `ffmpeg` transcode.
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "wav", "ogg", "oga", "opus", "flac", "m4a", "aac", "wma", "aiff", "aif", "weba",
];

/// Video/audio extensions that browsers/WebView2 usually cannot decode natively and benefit from `ffmpeg`.
const FFMPEG_PREFERRED_EXTENSIONS: &[&str] = &[
    "mkv", "avi", "flv", "wmv", "m2ts", "3gp", "mpg", "mpeg", "wma", "aiff", "aif",
];

/// Metadata extracted cheaply from an image file header without decoding full pixel buffers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageMeta {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub byte_len: u64,
    pub format: String,
    pub is_svg: bool,
    pub is_animated: bool,
}

/// One media track discovered by inspecting container headers (`IMediaTrack` in `mediaCodecs.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaTrack {
    pub kind: &'static str, // "video" | "audio"
    pub codec: String,
    pub name: Option<String>,
}

/// Container and codec metadata probed from a video or audio file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaMeta {
    pub is_video: bool,
    pub byte_len: u64,
    pub container: String,
    pub tracks: Vec<MediaTrack>,
    pub needs_ffmpeg: bool,
    pub duration_secs: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// Result of probing a file before opening it in an editor tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOpenKind {
    Text { byte_len: u64, large: bool },
    Image(ImageMeta),
    Video(MediaMeta),
    Audio(MediaMeta),
    Binary { byte_len: u64 },
}

fn lower_ext(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
}

pub fn is_image_path(path: &Path) -> bool {
    lower_ext(path).is_some_and(|e| IMAGE_EXTENSIONS.contains(&e.as_str()))
}

pub fn is_video_path(path: &Path) -> bool {
    lower_ext(path).is_some_and(|e| VIDEO_EXTENSIONS.contains(&e.as_str()))
}

pub fn is_audio_path(path: &Path) -> bool {
    lower_ext(path).is_some_and(|e| AUDIO_EXTENSIONS.contains(&e.as_str()))
}

pub fn is_media_path(path: &Path) -> bool {
    is_image_path(path) || is_video_path(path) || is_audio_path(path)
}

/// Formats a byte count into a short human-readable label (`42 B`, `12.4 KB`, `3.8 MB`, `1.2 GB`).
pub fn format_byte_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.2} MB", b / MB)
    } else {
        format!("{:.2} GB", b / GB)
    }
}

/// Heuristic binary check on the leading bytes of a file (mirrors VS Code's `detectEncodingByBOM`
/// + `detectEncodingFromBuffer` zero-byte test).
pub fn is_binary_bytes(sample: &[u8]) -> bool {
    if sample.is_empty() {
        return false;
    }
    // UTF-8, UTF-16 LE/BE, UTF-32 LE/BE BOMs are explicitly text.
    if sample.starts_with(&[0xEF, 0xBB, 0xBF])
        || sample.starts_with(&[0xFF, 0xFE])
        || sample.starts_with(&[0xFE, 0xFF])
    {
        return false;
    }
    // Any NUL byte in the leading probe strongly indicates a binary file.
    if sample.contains(&0) {
        return true;
    }
    // Valid UTF-8 without NUL bytes is text unless heavily packed with raw control bytes.
    let mut suspicious = 0usize;
    for &b in sample {
        if b < 0x09 || (b > 0x0D && b < 0x20 && b != 0x1B) || b == 0x7F {
            suspicious += 1;
        }
    }
    suspicious * 10 > sample.len() * 3
}

/// Probes `path` using only metadata + a small header read (never loads huge files into memory).
pub fn probe_file(path: &Path) -> std::io::Result<FileOpenKind> {
    let meta = fs::metadata(path)?;
    let byte_len = meta.len();

    if is_image_path(path) {
        return Ok(FileOpenKind::Image(read_image_meta(path, byte_len)));
    }
    if is_video_path(path) {
        return Ok(FileOpenKind::Video(read_media_meta(path, byte_len, true)));
    }
    if is_audio_path(path) {
        return Ok(FileOpenKind::Audio(read_media_meta(path, byte_len, false)));
    }

    let mut file = File::open(path)?;
    let mut buf = vec![0u8; (byte_len as usize).min(BINARY_PROBE_BYTES)];
    let n = file.read(&mut buf)?;
    buf.truncate(n);

    if is_binary_bytes(&buf) {
        return Ok(FileOpenKind::Binary { byte_len });
    }

    Ok(FileOpenKind::Text {
        byte_len,
        large: byte_len >= LARGE_FILE_BYTES,
    })
}

/// Reads dimensions and format info from an image header in O(1) bytes.
pub fn read_image_meta(path: &Path, byte_len: u64) -> ImageMeta {
    let ext = lower_ext(path).unwrap_or_default();
    let is_svg = ext == "svg";
    let format = match ext.as_str() {
        "jpg" | "jpeg" | "jpe" => "JPEG",
        "png" => "PNG",
        "webp" => "WebP",
        "gif" => "GIF",
        "bmp" => "BMP",
        "ico" => "ICO",
        "tif" | "tiff" => "TIFF",
        "svg" => "SVG",
        "tga" => "TGA",
        "qoi" => "QOI",
        "pbm" => "PBM",
        "pgm" => "PGM",
        "ppm" => "PPM",
        "pam" => "PAM",
        "hdr" => "HDR",
        "exr" => "EXR",
        "dds" => "DDS",
        "ff" | "farbfeld" => "Farbfeld",
        "avif" => "AVIF",
        _ => "Image",
    }
    .to_string();

    let mut head = Vec::new();
    if let Ok(mut f) = File::open(path) {
        let cap = if is_svg || ext == "gif" || ext == "jpg" || ext == "jpeg" || ext == "jpe" {
            65_536
        } else {
            4096
        };
        let mut buf = vec![0u8; (byte_len as usize).min(cap)];
        if let Ok(n) = f.read(&mut buf) {
            buf.truncate(n);
            head = buf;
        }
    }

    let (width, height, is_animated) = parse_image_header(&head, is_svg);
    ImageMeta {
        width,
        height,
        byte_len,
        format,
        is_svg,
        is_animated,
    }
}

fn parse_image_header(data: &[u8], is_svg: bool) -> (Option<u32>, Option<u32>, bool) {
    if is_svg {
        let (w, h) = parse_svg_dimensions(data);
        return (w, h, false);
    }
    // PNG: 8-byte signature + IHDR chunk
    if data.len() >= 24 && data.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        let w = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
        let h = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
        let apng = data.windows(4).any(|w| w == b"acTL");
        return (Some(w), Some(h), apng);
    }
    // GIF87a / GIF89a
    if data.len() >= 10 && (data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a")) {
        let w = u16::from_le_bytes([data[6], data[7]]) as u32;
        let h = u16::from_le_bytes([data[8], data[9]]) as u32;
        let anim = gif_has_multiple_frames(data);
        return (Some(w), Some(h), anim);
    }
    // WebP (RIFF....WEBP)
    if data.len() >= 30 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return parse_webp_header(data);
    }
    // JPEG
    if data.len() >= 4 && data[0] == 0xFF && data[1] == 0xD8 {
        let (w, h) = parse_jpeg_dimensions(data);
        return (w, h, false);
    }
    // BMP
    if data.len() >= 26 && &data[0..2] == b"BM" {
        let w = i32::from_le_bytes([data[18], data[19], data[20], data[21]]).unsigned_abs();
        let h = i32::from_le_bytes([data[22], data[23], data[24], data[25]]).unsigned_abs();
        return (Some(w), Some(h), false);
    }
    // ICO
    if data.len() >= 22 && data[0..4] == [0, 0, 1, 0] {
        let count = u16::from_le_bytes([data[4], data[5]]) as usize;
        let mut best: Option<(u32, u32)> = None;
        for i in 0..count.min(32) {
            let off = 6 + i * 16;
            if off + 2 > data.len() {
                break;
            }
            let w = if data[off] == 0 { 256 } else { data[off] as u32 };
            let h = if data[off + 1] == 0 { 256 } else { data[off + 1] as u32 };
            if best.is_none_or(|(bw, bh)| w * h > bw * bh) {
                best = Some((w, h));
            }
        }
        return (best.map(|b| b.0), best.map(|b| b.1), false);
    }
    // QOI
    if data.len() >= 12 && &data[0..4] == b"qoif" {
        let w = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
        let h = u32::from_be_bytes([data[8], data[9], data[10], data[11]]);
        return (Some(w), Some(h), false);
    }
    // Farbfeld
    if data.len() >= 16 && &data[0..8] == b"farbfeld" {
        let w = u32::from_be_bytes([data[8], data[9], data[10], data[11]]);
        let h = u32::from_be_bytes([data[12], data[13], data[14], data[15]]);
        return (Some(w), Some(h), false);
    }
    // DDS
    if data.len() >= 20 && &data[0..4] == b"DDS " {
        let h = u32::from_le_bytes([data[12], data[13], data[14], data[15]]);
        let w = u32::from_le_bytes([data[16], data[17], data[18], data[19]]);
        return (Some(w), Some(h), false);
    }
    // TIFF (II* or MM*)
    if data.len() >= 8 && ((data[0] == b'I' && data[1] == b'I' && data[2] == 42 && data[3] == 0)
        || (data[0] == b'M' && data[1] == b'M' && data[2] == 0 && data[3] == 42))
    {
        let (w, h) = parse_tiff_dimensions(data);
        return (w, h, false);
    }
    // AVIF / HEIF (ISO BMFF `ftyp` + `ispe` box)
    if data.len() >= 24 && &data[4..8] == b"ftyp" {
        let (w, h) = parse_isobmff_ispe(data);
        return (w, h, false);
    }
    // PNM (P1..P6)
    if data.len() >= 7 && data[0] == b'P' && (b'1'..=b'6').contains(&data[1]) {
        let (w, h) = parse_pnm_dimensions(data);
        return (w, h, false);
    }
    (None, None, false)
}

fn gif_has_multiple_frames(data: &[u8]) -> bool {
    // Look for >1 Graphics Control Extension (`0x21 0xF9 0x04`) in the leading 64 KB.
    let mut gce = 0usize;
    for w in data.windows(3) {
        if w == [0x21, 0xF9, 0x04] {
            gce += 1;
            if gce >= 2 {
                return true;
            }
        }
    }
    false
}

fn parse_webp_header(data: &[u8]) -> (Option<u32>, Option<u32>, bool) {
    let chunk = &data[12..16];
    if chunk == b"VP8X" && data.len() >= 30 {
        let flags = data[20];
        let anim = (flags & 0x02) != 0;
        let w = 1 + (data[24] as u32 | ((data[25] as u32) << 8) | ((data[26] as u32) << 16));
        let h = 1 + (data[27] as u32 | ((data[28] as u32) << 8) | ((data[29] as u32) << 16));
        return (Some(w), Some(h), anim);
    }
    if chunk == b"VP8 " && data.len() >= 30 && data[23..26] == [0x9D, 0x01, 0x2A] {
        let w = (u16::from_le_bytes([data[26], data[27]]) & 0x3FFF) as u32;
        let h = (u16::from_le_bytes([data[28], data[29]]) & 0x3FFF) as u32;
        return (Some(w), Some(h), false);
    }
    if chunk == b"VP8L" && data.len() >= 25 && data[20] == 0x2F {
        let bits = u32::from_le_bytes([data[21], data[22], data[23], data[24]]);
        let w = (bits & 0x3FFF) + 1;
        let h = ((bits >> 14) & 0x3FFF) + 1;
        return (Some(w), Some(h), false);
    }
    (None, None, false)
}

fn parse_jpeg_dimensions(data: &[u8]) -> (Option<u32>, Option<u32>) {
    let mut i = 2usize;
    while i + 9 < data.len() {
        if data[i] != 0xFF {
            i += 1;
            continue;
        }
        while i < data.len() && data[i] == 0xFF {
            i += 1;
        }
        if i >= data.len() {
            break;
        }
        let marker = data[i];
        i += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if (0xD0..=0xD8).contains(&marker) || marker == 0x01 {
            continue;
        }
        if i + 2 > data.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > data.len() {
            break;
        }
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof && seg_len >= 7 {
            let h = u16::from_be_bytes([data[i + 3], data[i + 4]]) as u32;
            let w = u16::from_be_bytes([data[i + 5], data[i + 6]]) as u32;
            return (Some(w), Some(h));
        }
        i += seg_len;
    }
    (None, None)
}

fn parse_tiff_dimensions(data: &[u8]) -> (Option<u32>, Option<u32>) {
    let le = data[0] == b'I';
    let r16 = |off: usize| -> Option<u16> {
        let b = data.get(off..off + 2)?;
        Some(if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) })
    };
    let r32 = |off: usize| -> Option<u32> {
        let b = data.get(off..off + 4)?;
        Some(if le {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        })
    };
    let Some(ifd_off) = r32(4).map(|v| v as usize) else { return (None, None) };
    let Some(count) = r16(ifd_off).map(|v| v as usize) else { return (None, None) };
    let (mut width, mut height) = (None, None);
    for i in 0..count.min(64) {
        let off = ifd_off + 2 + i * 12;
        let (Some(tag), Some(ty)) = (r16(off), r16(off + 2)) else { break };
        let val = if ty == 3 {
            r16(off + 8).map(|v| v as u32)
        } else {
            r32(off + 8)
        };
        if tag == 256 {
            width = val;
        } else if tag == 257 {
            height = val;
        }
    }
    (width, height)
}

fn parse_isobmff_ispe(data: &[u8]) -> (Option<u32>, Option<u32>) {
    // Search for `ispe` FullBox: [size(4)] "ispe" [version(1)+flags(3)] [width(4)] [height(4)].
    for (idx, w) in data.windows(4).enumerate() {
        if w == b"ispe" && idx + 16 <= data.len() {
            let width = u32::from_be_bytes([data[idx + 8], data[idx + 9], data[idx + 10], data[idx + 11]]);
            let height = u32::from_be_bytes([data[idx + 12], data[idx + 13], data[idx + 14], data[idx + 15]]);
            if width > 0 && height > 0 && width <= 65536 && height <= 65536 {
                return (Some(width), Some(height));
            }
        }
    }
    (None, None)
}

fn parse_pnm_dimensions(data: &[u8]) -> (Option<u32>, Option<u32>) {
    let text = String::from_utf8_lossy(&data[2..data.len().min(256)]);
    let mut nums = Vec::new();
    for line in text.lines() {
        let code = line.split('#').next().unwrap_or("");
        for tok in code.split_whitespace() {
            if let Ok(n) = tok.parse::<u32>() {
                nums.push(n);
                if nums.len() >= 2 {
                    return (Some(nums[0]), Some(nums[1]));
                }
            }
        }
    }
    (None, None)
}

fn parse_svg_dimensions(data: &[u8]) -> (Option<u32>, Option<u32>) {
    let text = String::from_utf8_lossy(data);
    let Some(svg_start) = text.find("<svg") else { return (None, None) };
    let rest = &text[svg_start..];
    let Some(svg_end) = rest.find('>') else { return (None, None) };
    let tag = &rest[..svg_end];

    let extract_attr = |name: &str| -> Option<String> {
        for quote in ['"', '\''] {
            let needle = format!("{name}={quote}");
            if let Some(pos) = tag.find(&needle) {
                let after = &tag[pos + needle.len()..];
                if let Some(end) = after.find(quote) {
                    return Some(after[..end].trim().to_string());
                }
            }
        }
        None
    };

    let parse_len = |s: &str| -> Option<u32> {
        let num = s.trim().trim_end_matches("px").trim();
        num.parse::<f32>().ok().filter(|&v| v > 0.0).map(|v| v.round() as u32)
    };

    let w = extract_attr("width").and_then(|s| parse_len(&s));
    let h = extract_attr("height").and_then(|s| parse_len(&s));
    if w.is_some() && h.is_some() {
        return (w, h);
    }
    if let Some(vb) = extract_attr("viewBox") {
        let parts: Vec<f32> = vb
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<f32>().ok())
            .collect();
        if parts.len() == 4 && parts[2] > 0.0 && parts[3] > 0.0 {
            return (Some(parts[2].round() as u32), Some(parts[3].round() as u32));
        }
    }
    (w, h)
}

/// Probes container & track codecs from a video or audio file (`mediaCodecs.ts`).
pub fn read_media_meta(path: &Path, byte_len: u64, is_video: bool) -> MediaMeta {
    let ext = lower_ext(path).unwrap_or_default();
    let needs_ffmpeg = FFMPEG_PREFERRED_EXTENSIONS.contains(&ext.as_str());
    let mut container = ext.to_ascii_uppercase();
    let mut tracks = Vec::new();
    let mut duration_secs = None;

    if let Ok(mut f) = File::open(path) {
        let mut head = vec![0u8; (byte_len as usize).min(256 * 1024)];
        let n = f.read(&mut head).unwrap_or(0);
        head.truncate(n);

        if head.len() >= 12 && &head[4..8] == b"ftyp" {
            container = if ext == "mov" { "MOV".into() } else { "MP4".into() };
            tracks = scan_mp4_codecs(&head);
            // If `moov` is at the end of the file, peek the tail 256 KB too.
            if tracks.is_empty() && byte_len > head.len() as u64 {
                let tail_start = byte_len.saturating_sub(256 * 1024);
                if f.seek(SeekFrom::Start(tail_start)).is_ok() {
                    let mut tail = vec![0u8; (byte_len - tail_start) as usize];
                    if let Ok(m) = f.read(&mut tail) {
                        tail.truncate(m);
                        tracks = scan_mp4_codecs(&tail);
                    }
                }
            }
        } else if head.len() >= 4 && head[0..4] == [0x1A, 0x45, 0xDF, 0xA3] {
            let is_webm = head[..head.len().min(64)].windows(4).any(|w| w == b"webm");
            container = if is_webm { "WebM".into() } else { "Matroska (MKV)".into() };
            tracks = scan_ebml_codecs(&head);
        } else if head.starts_with(b"OggS") {
            container = "Ogg".into();
            if head.windows(8).any(|w| w == b"OpusHead") {
                tracks.push(MediaTrack { kind: "audio", codec: "opus".into(), name: Some("Opus".into()) });
            }
            if head.windows(7).any(|w| w == b"\x01vorbis") {
                tracks.push(MediaTrack { kind: "audio", codec: "vorbis".into(), name: Some("Vorbis".into()) });
            }
            if head.windows(7).any(|w| w == b"\x80theora") {
                tracks.push(MediaTrack { kind: "video", codec: "theora".into(), name: Some("Theora".into()) });
            }
            if head.windows(4).any(|w| w == b"fLaC") {
                tracks.push(MediaTrack { kind: "audio", codec: "flac".into(), name: Some("FLAC".into()) });
            }
        } else if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WAVE" {
            container = "WAV".into();
            if let Some((codec, name, dur)) = parse_wav_header(&head, byte_len) {
                tracks.push(MediaTrack { kind: "audio", codec, name: Some(name) });
                duration_secs = dur;
            }
        } else if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"AVI " {
            container = "AVI".into();
        } else if head.starts_with(b"fLaC") && head.len() >= 26 {
            container = "FLAC".into();
            tracks.push(MediaTrack { kind: "audio", codec: "flac".into(), name: Some("FLAC".into()) });
            // STREAMINFO block at offset 8: sample rate (20 bits) + total samples (36 bits).
            let sr = ((head[18] as u32) << 12) | ((head[19] as u32) << 4) | ((head[20] as u32) >> 4);
            let samples = (((head[21] & 0x0F) as u64) << 32)
                | ((head[22] as u64) << 24)
                | ((head[23] as u64) << 16)
                | ((head[24] as u64) << 8)
                | (head[25] as u64);
            if sr > 0 && samples > 0 {
                duration_secs = Some(samples / sr as u64);
            }
        } else if head.starts_with(b"ID3") || (head.len() >= 2 && head[0] == 0xFF && (head[1] & 0xE0) == 0xE0) {
            container = "MP3".into();
            tracks.push(MediaTrack { kind: "audio", codec: "mp3".into(), name: Some("MP3".into()) });
        }
    }

    MediaMeta {
        is_video,
        byte_len,
        container,
        tracks,
        needs_ffmpeg,
        duration_secs,
        width: None,
        height: None,
    }
}

fn scan_mp4_codecs(buf: &[u8]) -> Vec<MediaTrack> {
    let known: &[(&[u8; 4], &'static str, &str, &str)] = &[
        (b"avc1", "video", "avc1", "H.264"),
        (b"avc3", "video", "avc3", "H.264"),
        (b"hvc1", "video", "hvc1", "H.265 / HEVC"),
        (b"hev1", "video", "hev1", "H.265 / HEVC"),
        (b"av01", "video", "av01", "AV1"),
        (b"vp09", "video", "vp09", "VP9"),
        (b"mp4v", "video", "mp4v", "MPEG-4"),
        (b"mp4a", "audio", "mp4a", "AAC"),
        (b"Opus", "audio", "opus", "Opus"),
        (b"fLaC", "audio", "flac", "FLAC"),
        (b"ac-3", "audio", "ac-3", "AC-3 (Dolby Digital)"),
        (b"ec-3", "audio", "ec-3", "E-AC-3"),
    ];
    let mut out = Vec::new();
    // Look for `stsd` sample description boxes to avoid false positives in payload data.
    let mut pos = 0usize;
    while let Some(rel) = buf[pos..].windows(4).position(|w| w == b"stsd") {
        let start = pos + rel + 4;
        let end = (start + 96).min(buf.len());
        let slice = &buf[start..end];
        for &(tag, kind, codec, name) in known {
            if slice.windows(4).any(|w| w == tag)
                && !out.iter().any(|t: &MediaTrack| t.codec == codec)
            {
                out.push(MediaTrack {
                    kind,
                    codec: codec.to_string(),
                    name: Some(name.to_string()),
                });
            }
        }
        pos = start;
    }
    out
}

fn scan_ebml_codecs(buf: &[u8]) -> Vec<MediaTrack> {
    let known: &[(&[u8], &'static str, &str, &str)] = &[
        (b"V_VP8", "video", "vp8", "VP8"),
        (b"V_VP9", "video", "vp9", "VP9"),
        (b"V_AV1", "video", "av01", "AV1"),
        (b"V_MPEG4/ISO/AVC", "video", "avc1", "H.264"),
        (b"V_MPEGH/ISO/HEVC", "video", "hvc1", "H.265 / HEVC"),
        (b"A_OPUS", "audio", "opus", "Opus"),
        (b"A_VORBIS", "audio", "vorbis", "Vorbis"),
        (b"A_AAC", "audio", "mp4a", "AAC"),
        (b"A_FLAC", "audio", "flac", "FLAC"),
        (b"A_MPEG/L3", "audio", "mp3", "MP3"),
        (b"A_AC3", "audio", "ac-3", "AC-3"),
        (b"A_EAC3", "audio", "ec-3", "E-AC-3"),
        (b"A_DTS", "audio", "dts", "DTS"),
    ];
    let mut out = Vec::new();
    for &(needle, kind, codec, name) in known {
        if buf.windows(needle.len()).any(|w| w == needle)
            && !out.iter().any(|t: &MediaTrack| t.codec == codec)
        {
            out.push(MediaTrack {
                kind,
                codec: codec.to_string(),
                name: Some(name.to_string()),
            });
        }
    }
    out
}

fn parse_wav_header(buf: &[u8], byte_len: u64) -> Option<(String, String, Option<u64>)> {
    let mut i = 12usize;
    while i + 8 <= buf.len() {
        let id = &buf[i..i + 4];
        let size = u32::from_le_bytes([buf[i + 4], buf[i + 5], buf[i + 6], buf[i + 7]]) as usize;
        if id == b"fmt " && i + 8 + 16 <= buf.len() {
            let fmt = u16::from_le_bytes([buf[i + 8], buf[i + 9]]);
            let byte_rate = u32::from_le_bytes([buf[i + 16], buf[i + 17], buf[i + 18], buf[i + 19]]);
            let (codec, name) = match fmt {
                1 => ("pcm", "PCM"),
                3 => ("ieee_float", "IEEE Float PCM"),
                6 => ("alaw", "A-law"),
                7 => ("mulaw", "mu-law"),
                0x55 => ("mp3", "MP3"),
                _ => ("wav", "WAV"),
            };
            let dur = (byte_rate > 0).then(|| byte_len.saturating_sub(44) / byte_rate as u64);
            return Some((codec.to_string(), name.to_string(), dur));
        }
        i = i.saturating_add(8).saturating_add(size).saturating_add(size & 1);
    }
    None
}

fn silent_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Checks if `ffmpeg` is available on `PATH`.
pub fn ffmpeg_available() -> bool {
    silent_command("ffmpeg")
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Remuxes (fast stream copy) or transcodes a media file via `ffmpeg` into a browser-playable MP4/MP3
/// inside `cache_dir` so MKV/AVI/MOV/FLV/HEVC/WMA/etc. play seamlessly inside the media viewer.
pub fn transcode_for_playback(src: &Path, cache_dir: &Path, is_video: bool) -> Result<PathBuf, String> {
    if !ffmpeg_available() {
        return Err("ffmpeg was not found on PATH".into());
    }
    fs::create_dir_all(cache_dir).map_err(|e| e.to_string())?;
    let stamp = fs::metadata(src)
        .ok()
        .and_then(|m| {
            let t = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
            Some((m.len(), t))
        })
        .unwrap_or((0, 0));
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in src.to_string_lossy().as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash ^= stamp.0.wrapping_mul(0x9e3779b97f4a7c15) ^ stamp.1;
    let out_ext = if is_video { "mp4" } else { "m4a" };
    let out_path = cache_dir.join(format!("media-{hash:016x}.{out_ext}"));
    if out_path.is_file() && fs::metadata(&out_path).is_ok_and(|m| m.len() > 0) {
        return Ok(out_path);
    }

    let tmp_path = cache_dir.join(format!("media-{hash:016x}.tmp.{out_ext}"));
    let _ = fs::remove_file(&tmp_path);

    // Transcode directly to universally supported H.264/AAC (or AAC audio) with `+faststart` for instant seeking.
    let mut cmd = silent_command("ffmpeg");
    cmd.args(["-y", "-loglevel", "error", "-i"]).arg(src);
    if is_video {
        cmd.args([
            "-c:v", "libx264", "-preset", "ultrafast", "-crf", "23", "-pix_fmt", "yuv420p",
            "-c:a", "aac", "-b:a", "160k", "-movflags", "+faststart",
        ]);
    } else {
        cmd.args(["-vn", "-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"]);
    }
    cmd.arg(&tmp_path);

    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        let _ = fs::remove_file(&tmp_path);
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if msg.is_empty() { "ffmpeg conversion failed".into() } else { msg });
    }
    fs::rename(&tmp_path, &out_path).map_err(|e| e.to_string())?;
    Ok(out_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_detection_handles_text_utf16_and_nul_bytes() {
        assert!(!is_binary_bytes(b"fn main() { println!(\"hola\"); }\n"));
        assert!(!is_binary_bytes(b""));
        assert!(!is_binary_bytes(&[0xFF, 0xFE, b'h', 0, b'i', 0]));
        assert!(!is_binary_bytes(&[0xEF, 0xBB, 0xBF, b'o', b'k']));
        assert!(is_binary_bytes(&[0x7F, b'E', b'L', b'F', 0x02, 0x00, 0x01]));
        assert!(is_binary_bytes(b"hello\x00world"));
    }

    #[test]
    fn png_gif_svg_and_qoi_headers_parse_dimensions() {
        // Minimal 320x240 PNG signature + IHDR
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R'];
        png.extend_from_slice(&320u32.to_be_bytes());
        png.extend_from_slice(&240u32.to_be_bytes());
        assert_eq!(parse_image_header(&png, false), (Some(320), Some(240), false));

        // Animated GIF 64x32
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&64u16.to_le_bytes());
        gif.extend_from_slice(&32u16.to_le_bytes());
        gif.extend_from_slice(&[0x21, 0xF9, 0x04, 0, 0, 0, 0, 0x21, 0xF9, 0x04]);
        assert_eq!(parse_image_header(&gif, false), (Some(64), Some(32), true));

        // SVG via viewBox
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 96"><rect/></svg>"#;
        assert_eq!(parse_image_header(svg, true), (Some(128), Some(96), false));

        // QOI 800x600
        let mut qoi = b"qoif".to_vec();
        qoi.extend_from_slice(&800u32.to_be_bytes());
        qoi.extend_from_slice(&600u32.to_be_bytes());
        assert_eq!(parse_image_header(&qoi, false), (Some(800), Some(600), false));
    }

    #[test]
    fn media_codecs_detects_mp4_and_webm_tracks() {
        let mut mp4 = Vec::new();
        mp4.extend_from_slice(b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00");
        mp4.extend_from_slice(b"stsd\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x20avc1");
        mp4.extend_from_slice(b"stsd\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x20mp4a");
        let tracks = scan_mp4_codecs(&mp4);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].codec, "avc1");
        assert_eq!(tracks[1].codec, "mp4a");

        let ebml = b"\x1A\x45\xDF\xA3...webm...V_VP9...A_OPUS";
        let wtracks = scan_ebml_codecs(ebml);
        assert_eq!(wtracks.len(), 2);
        assert_eq!(wtracks[0].name.as_deref(), Some("VP9"));
        assert_eq!(wtracks[1].name.as_deref(), Some("Opus"));
    }

    #[test]
    fn format_byte_size_formats_units() {
        assert_eq!(format_byte_size(512), "512 B");
        assert_eq!(format_byte_size(2048), "2.0 KB");
        assert_eq!(format_byte_size(5 * 1024 * 1024), "5.00 MB");
    }
}
