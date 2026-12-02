//! Non-text and specialized editor tab states:
//! - Native Image Viewer (`mediaPreview/browser/imagePreviewEditor.ts`)
//! - Git Side-by-Side Image Diff
//! - Video / Audio Player (`mediaPreview/browser/mediaPlayerEditorInput.ts`)
//! - Binary File Guard
//! - Live Markdown Preview (`markdown-language-features`)
//! - 3-Way Git Merge Editor (`mergeEditor`)

use sabicode_fs::{ImageMeta, MediaMeta};
use std::path::PathBuf;

use crate::merge::ConflictChoice;

#[derive(Clone, Debug)]
pub struct ImageViewState {
    pub meta: ImageMeta,
    /// `0.0` = Fit to viewport; positive values are explicit scale factors (`0.05..=32.0`).
    pub zoom: f32,
    pub pan_x: f32,
    pub pan_y: f32,
    pub checkerboard: bool,
    pub reload_nonce: u64,
}

impl ImageViewState {
    pub fn new(meta: ImageMeta) -> Self {
        Self {
            meta,
            zoom: 0.0,
            pan_x: 0.0,
            pan_y: 0.0,
            checkerboard: true,
            reload_nonce: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ImageDiffState {
    pub original_label: String,
    pub modified_label: String,
    pub original_path: Option<PathBuf>,
    pub original_meta: Option<ImageMeta>,
    pub modified_path: Option<PathBuf>,
    pub modified_meta: Option<ImageMeta>,
    pub zoom: f32,
    pub checkerboard: bool,
}

#[derive(Clone, Debug)]
pub struct MediaPlayerState {
    pub meta: MediaMeta,
    pub playback_path: PathBuf,
    pub transcoding: bool,
    pub error: Option<String>,
    pub auto_play: bool,
    pub loop_playback: bool,
    pub playback_rate: f32,
    pub media_width: Option<u32>,
    pub media_height: Option<u32>,
    pub duration_secs: Option<f64>,
}

impl MediaPlayerState {
    pub fn new(path: PathBuf, meta: MediaMeta, auto_play: bool, loop_playback: bool) -> Self {
        let transcoding = meta.needs_ffmpeg;
        Self {
            meta,
            playback_path: path,
            transcoding,
            error: None,
            auto_play,
            loop_playback,
            playback_rate: 1.0,
            media_width: None,
            media_height: None,
            duration_secs: None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct MergeEditorState {
    pub choices: Vec<Option<ConflictChoice>>,
    pub active_conflict: usize,
    pub scroll_line: usize,
    pub result_scroll_line: usize,
}

/// Specialized editor content rendered instead of the plain text code surface.
#[derive(Clone, Debug)]
pub enum SpecialTab {
    Image(ImageViewState),
    ImageDiff(ImageDiffState),
    Media(MediaPlayerState),
    Binary {
        byte_len: u64,
    },
    MarkdownPreview {
        source_path: Option<PathBuf>,
        /// Target logical source line for synchronized scrolling.
        sync_line: usize,
    },
    MergeEditor(MergeEditorState),
}
