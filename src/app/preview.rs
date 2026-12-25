//! Preview state management

use std::collections::HashMap;
use std::path::PathBuf;

use image::GenericImageView;

use crate::app::preview_worker::{
    CachedPreview, PreviewCache, PreviewKind, PreviewPayload, PreviewWorker,
};
use crate::app::video::{extract_thumbnail, is_video_file};
use crate::app::ImageLoader;
use crate::core::{AppState, ViewMode};
use crate::git::{DiffLine, FileStatus};
use crate::handler::key::KeyAction;
use crate::render::preview::window::TextAnchor;
use crate::render::{
    find_pdftoppm, is_archive_file, is_binary_file, is_image_file, is_pdf_file, is_tar_gz_file,
    is_text_file, looks_like_text, ArchivePreview, CustomPreview, DiffPreview, DirectoryInfo,
    HexPreview, ImagePreview, PdfPreview, Picker, TextPreview, VideoPreview,
};

/// Text in a file whose extension is not in the known text list.
///
/// Media, archives, and PDFs are excluded before sniffing, because some of
/// them, such as hand written PDFs, are plain ASCII yet need their own preview.
fn is_unlisted_text_file(path: &std::path::Path) -> bool {
    !(is_image_file(path)
        || is_video_file(path)
        || is_archive_file(path)
        || is_tar_gz_file(path)
        || is_pdf_file(path))
        && looks_like_text(path)
}

enum TextPagePosition {
    Offset(usize),
    Line(u64),
    Bottom,
}

#[derive(Default)]
pub struct PreviewState {
    pub text: Option<TextPreview>,
    pub image: Option<ImagePreview>,
    pub dir_info: Option<DirectoryInfo>,
    pub hex: Option<HexPreview>,
    pub archive: Option<ArchivePreview>,
    pub pdf: Option<PdfPreview>,
    pub diff: Option<DiffPreview>,
    pub custom: Option<CustomPreview>,
    pub video: Option<VideoPreview>,
    pub last_path: Option<PathBuf>,
    image_loader: ImageLoader,
    pub loading_image_path: Option<PathBuf>,
    pub loading_video_thumbnail: Option<PathBuf>,
    preview_worker: PreviewWorker,
    /// LRU preview cache
    preview_cache: PreviewCache,
    pub is_loading: bool,
    /// Serial number of the latest preview request
    pending_serial: u64,
    pending_text_position: Option<TextPagePosition>,
    /// The file on screen, which `refresh` asked to read again.
    refreshing: Option<PathBuf>,
    /// The next file replaces the one on screen only once it has been read.
    switching: bool,
    /// The content comes from this file, or an old version of it, and stays on
    /// screen until the requested one is there.
    outdated: Option<PathBuf>,
    /// First line that differs from the version shown before.
    changed_line: Option<usize>,
}

/// The first line at which the new version differs.
fn first_change<T: PartialEq>(old: &[T], new: &[T], counts: impl Fn(&T) -> bool) -> Option<usize> {
    new.iter()
        .enumerate()
        .position(|(i, line)| counts(line) && old.get(i) != Some(line))
}

impl PreviewState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear_all(&mut self) {
        self.pending_serial = self.preview_worker.cancel();
        self.pending_text_position = None;
        self.outdated = None;
        self.changed_line = None;
        self.is_loading = false;
        self.image_loader.cancel();
        self.loading_image_path = None;
        self.loading_video_thumbnail = None;
        self.text = None;
        self.image = None;
        self.dir_info = None;
        self.hex = None;
        self.archive = None;
        self.pdf = None;
        self.diff = None;
        self.custom = None;
        self.video = None;
    }

    /// Discard cached content after an explicit or watched filesystem refresh.
    pub fn invalidate(&mut self) {
        self.preview_cache.clear();
        self.image_loader.cancel();
        self.loading_image_path = None;
        self.loading_video_thumbnail = None;
        self.last_path = None;
        self.is_loading = false;
        self.clear_all();
    }

    /// Read the file again after a watched change, without a blank screen in
    /// between: the old content stays until the new one is there.
    pub fn refresh(&mut self) {
        let kept = self.text.is_some()
            || self.diff.is_some()
            || self.dir_info.is_some()
            || self.archive.is_some();
        if !kept {
            self.invalidate();
            return;
        }
        self.preview_cache.clear();
        // Content that is still waiting to be replaced keeps its own path.
        self.switching |= self.outdated.is_some();
        let requested = self.last_path.take().or(self.refreshing.take());
        self.refreshing = self.outdated.take().or(requested);
    }

    /// Like `refresh`, for a view that moves to another file by itself. It would
    /// blink if the old content went away first.
    pub fn switch(&mut self) {
        self.refresh();
        self.switching = true;
    }

    /// The file whose content is on screen while another one is being read.
    pub fn outdated_path(&self) -> Option<&PathBuf> {
        self.outdated.as_ref()
    }

    /// Bring the latest change of the file into view, if it is not there yet.
    pub fn scroll_to_change(&mut self, height: usize) {
        let Some(line) = self.changed_line.take() else {
            return;
        };
        let scroll = match (&mut self.diff, &mut self.text) {
            (Some(diff), _) => &mut diff.scroll,
            (None, Some(text)) => &mut text.scroll,
            _ => return,
        };
        if !(*scroll..*scroll + height).contains(&line) {
            *scroll = line.saturating_sub(height / 3);
        }
    }

    /// Update preview for the given path if it has changed
    pub fn update(
        &mut self,
        path: Option<&PathBuf>,
        image_picker: &mut Option<Picker>,
        state: &mut AppState,
    ) {
        self.update_with_custom(path, image_picker, state, &HashMap::new());
    }

    /// `custom_previews` maps file extensions to command templates.
    /// The command template can use `$f` as a placeholder for the file path.
    pub fn update_with_custom(
        &mut self,
        path: Option<&PathBuf>,
        image_picker: &mut Option<Picker>,
        state: &mut AppState,
        custom_previews: &HashMap<String, String>,
    ) {
        if path == self.last_path.as_ref() {
            return;
        }
        let shown = self.refreshing.take();
        let switching = std::mem::take(&mut self.switching);
        if shown.is_none() || (shown.as_ref() != path && !switching) {
            self.load(path, image_picker, state, custom_previews);
            return;
        }
        let text = self.text.take();
        let diff = self.diff.take();
        let dir_info = self.dir_info.take();
        let archive = self.archive.take();
        self.load(path, image_picker, state, custom_previews);
        if self.is_loading {
            self.text = text;
            self.diff = diff;
            self.dir_info = dir_info;
            self.archive = archive;
            self.outdated = shown;
        }
    }

    fn load(
        &mut self,
        path: Option<&PathBuf>,
        image_picker: &mut Option<Picker>,
        state: &mut AppState,
        custom_previews: &HashMap<String, String>,
    ) {
        self.image_loader.cancel();
        self.loading_image_path = None;
        self.loading_video_thumbnail = None;
        self.last_path = path.cloned();
        self.is_loading = false;
        // Every new selection starts without content from the previous file,
        // including when a cache hit or synchronous loader returns early.
        self.clear_all();

        let Some(path) = path else {
            self.clear_all();
            return;
        };

        if let Some(cmd) = path
            .extension()
            .and_then(|extension| extension.to_str())
            .and_then(|extension| custom_previews.get(extension))
        {
            if !path.is_dir() {
                match CustomPreview::execute(cmd, path) {
                    Ok(preview) => {
                        self.custom = Some(preview);
                        self.text = None;
                        self.image = None;
                        self.dir_info = None;
                        self.hex = None;
                        self.archive = None;
                        self.pdf = None;
                        self.diff = None;
                        return;
                    }
                    Err(e) => {
                        state.set_message(format!("Custom preview failed: {}", e));
                        // Fall through to default preview
                    }
                }
            }
        }

        let metadata = path.metadata().ok();
        let is_dir = metadata.as_ref().is_some_and(|metadata| metadata.is_dir());
        let is_file = metadata.as_ref().is_some_and(|metadata| metadata.is_file());

        if is_dir {
            if let Some(CachedPreview::Directory(ref info)) = self.preview_cache.get(path) {
                self.dir_info = Some(info.clone());
                self.text = None;
                self.image = None;
                self.hex = None;
                self.archive = None;
                self.pdf = None;
                self.diff = None;
                self.custom = None;
                return;
            }
            self.clear_all();
            self.is_loading = true;
            self.pending_serial =
                self.preview_worker
                    .request(path.to_path_buf(), PreviewKind::Directory, None, None);
        } else if is_text_file(path) || (is_file && is_unlisted_text_file(path)) {
            let git_status = state
                .git_status
                .as_ref()
                .map(|g| g.get_status(path))
                .unwrap_or(FileStatus::Clean);

            let has_changes = matches!(
                git_status,
                FileStatus::Modified | FileStatus::Added | FileStatus::Deleted
            );

            if has_changes {
                if let Some(CachedPreview::Diff(ref dp)) = self.preview_cache.get(path) {
                    self.diff = Some(dp.clone());
                    self.text = None;
                    self.image = None;
                    self.dir_info = None;
                    self.hex = None;
                    self.archive = None;
                    self.pdf = None;
                    self.custom = None;
                    return;
                }
                if let Some(ref git) = state.git_status {
                    let repo_root = git.repo_root().to_path_buf();
                    self.clear_all();
                    self.is_loading = true;
                    self.pending_serial = self.preview_worker.request(
                        path.to_path_buf(),
                        PreviewKind::Diff,
                        Some(repo_root),
                        Some(git_status),
                    );
                    return;
                }
            }

            if let Some(CachedPreview::Text(ref tp)) = self.preview_cache.get(path) {
                self.text = Some(tp.clone());
                self.image = None;
                self.dir_info = None;
                self.hex = None;
                self.archive = None;
                self.pdf = None;
                self.diff = None;
                self.custom = None;
                return;
            }
            self.clear_all();
            self.is_loading = true;
            self.pending_serial =
                self.preview_worker
                    .request(path.to_path_buf(), PreviewKind::Text, None, None);
        } else if is_image_file(path) {
            if self.image_loader.request(path.to_path_buf()) {
                self.image = None;
                self.text = None;
                self.dir_info = None;
                self.hex = None;
                self.archive = None;
                self.pdf = None;
                self.diff = None;
                self.custom = None;
                self.video = None;
                self.loading_image_path = Some(path.to_path_buf());
            }
        } else if is_video_file(path) {
            self.clear_all();
            self.is_loading = true;
            self.pending_serial =
                self.preview_worker
                    .request(path.to_path_buf(), PreviewKind::VideoMeta, None, None);
        } else if is_tar_gz_file(path) || is_archive_file(path) {
            if let Some(CachedPreview::Archive(ref ap)) = self.preview_cache.get(path) {
                self.archive = Some(ap.clone());
                self.text = None;
                self.image = None;
                self.dir_info = None;
                self.hex = None;
                self.pdf = None;
                self.diff = None;
                self.custom = None;
                return;
            }
            self.clear_all();
            self.is_loading = true;
            self.pending_serial =
                self.preview_worker
                    .request(path.to_path_buf(), PreviewKind::Archive, None, None);
        } else if is_pdf_file(path) {
            // PDF preview stays synchronous because Picker is not Send.
            if find_pdftoppm().is_some() {
                if let Some(ref mut picker) = image_picker {
                    match PdfPreview::load(path, 1, picker) {
                        Ok(pdf) => {
                            self.pdf = Some(pdf);
                            self.text = None;
                            self.image = None;
                            self.dir_info = None;
                            self.hex = None;
                            self.archive = None;
                            self.diff = None;
                            self.custom = None;
                        }
                        Err(e) => {
                            state.set_message(format!("Failed: preview - {}", e));
                            self.load_hex_fallback(path, state);
                        }
                    }
                } else {
                    self.load_hex_fallback(path, state);
                }
            } else {
                state.set_message("PDF preview requires pdftoppm (poppler-utils)");
                self.load_hex_fallback(path, state);
            }
        } else if is_binary_file(path) || is_file {
            // Hex preview stays synchronous because it reads only 4KB.
            match HexPreview::load(path) {
                Ok(hex) => {
                    self.hex = Some(hex);
                    self.text = None;
                    self.image = None;
                    self.dir_info = None;
                    self.archive = None;
                    self.pdf = None;
                    self.diff = None;
                    self.custom = None;
                }
                Err(e) => {
                    state.set_message(format!("Failed: preview - {}", e));
                    self.clear_all();
                }
            }
        } else {
            self.clear_all();
        }
    }

    /// Open a stamped content-search hit as plain text, bypassing custom and
    /// Git diff previews so the original match location remains meaningful.
    pub fn open_content_match(
        &mut self,
        path: PathBuf,
        anchor: TextAnchor,
        match_offset: u64,
        state: &mut AppState,
    ) {
        self.clear_all();
        self.last_path = Some(path.clone());
        state.preview_visible = true;
        state.mode = ViewMode::Preview { scroll: 0 };
        self.is_loading = true;
        self.pending_text_position = Some(TextPagePosition::Offset(0));
        self.pending_serial = self.preview_worker.request(
            path,
            PreviewKind::TextWindow {
                anchor,
                match_offset: Some(match_offset),
                backward: false,
            },
            None,
            None,
        );
    }

    /// Handle text navigation when it crosses a bounded page. Ordinary movement
    /// within the current page continues through the existing action handler.
    pub fn handle_text_navigation(&mut self, action: &KeyAction, state: &mut AppState) -> bool {
        if !matches!(
            action,
            KeyAction::PreviewScrollUp
                | KeyAction::PreviewScrollDown
                | KeyAction::PreviewPageUp
                | KeyAction::PreviewPageDown
                | KeyAction::PreviewToTop
                | KeyAction::PreviewToBottom
        ) {
            return false;
        }
        if self.is_loading {
            // A bottom scan may be long. Going to the top replaces it even if
            // the currently displayed page is already the first window.
            if matches!(action, KeyAction::PreviewToTop) && self.text.is_some() {
                if let Some(path) = self.last_path.clone() {
                    self.pending_text_position = Some(TextPagePosition::Offset(0));
                    self.pending_serial =
                        self.preview_worker
                            .request(path, PreviewKind::Text, None, None);
                    state.set_message("Loading text window…");
                }
            }
            return true;
        }
        let Some(text) = self.text.as_ref() else {
            return false;
        };
        let Some(anchor) = text.anchor.as_ref() else {
            return false;
        };
        let Some(path) = self.last_path.clone() else {
            return false;
        };
        let request = match action {
            KeyAction::PreviewScrollDown | KeyAction::PreviewPageDown => {
                let step = if matches!(action, KeyAction::PreviewPageDown) {
                    20
                } else {
                    1
                };
                let target = text.scroll.saturating_add(step);
                if target < text.lines.len() {
                    return false;
                }
                text.next.clone().map(|next| {
                    (
                        PreviewKind::TextWindow {
                            anchor: next,
                            match_offset: None,
                            backward: false,
                        },
                        TextPagePosition::Offset(target.saturating_sub(text.lines.len())),
                    )
                })
            }
            KeyAction::PreviewScrollUp | KeyAction::PreviewPageUp => {
                let step = if matches!(action, KeyAction::PreviewPageUp) {
                    20
                } else {
                    1
                };
                if text.scroll >= step || anchor.byte_offset == 0 {
                    return false;
                }
                let line = text
                    .first_line
                    .saturating_add(text.scroll as u64)
                    .saturating_sub(step as u64)
                    .max(1);
                Some((
                    PreviewKind::TextWindow {
                        anchor: anchor.clone(),
                        match_offset: None,
                        backward: true,
                    },
                    TextPagePosition::Line(line),
                ))
            }
            KeyAction::PreviewToTop if anchor.byte_offset > 0 => {
                Some((PreviewKind::Text, TextPagePosition::Offset(0)))
            }
            KeyAction::PreviewToBottom if text.next.is_some() => {
                Some((PreviewKind::TextBottom, TextPagePosition::Bottom))
            }
            _ => None,
        };
        let Some((kind, position)) = request else {
            return false;
        };
        self.pending_text_position = Some(position);
        self.is_loading = true;
        self.pending_serial = self.preview_worker.request(path, kind, None, None);
        state.set_message("Loading text window…");
        true
    }

    fn drop_outdated(&mut self) {
        if self.outdated.take().is_some() {
            self.text = None;
            self.diff = None;
            self.dir_info = None;
            self.archive = None;
        }
    }

    fn apply_diff(&mut self, path: PathBuf, mut diff: DiffPreview) {
        let same_file = self.outdated.as_ref() == Some(&path);
        if let Some(old) = self.diff.as_ref().filter(|_| same_file) {
            let (old_lines, lines) = (&old.diff.lines, &diff.diff.lines);
            // Headers hold line numbers and change along with any other line.
            self.changed_line = first_change(old_lines, lines, |line| {
                matches!(line, DiffLine::Added(_) | DiffLine::Removed(_))
            });
            diff.scroll = old.scroll.min(lines.len().saturating_sub(1));
        }
        self.drop_outdated();
        self.preview_cache
            .insert(path, CachedPreview::Diff(diff.clone()));
        self.diff = Some(diff);
    }

    fn apply_text_preview(
        &mut self,
        path: PathBuf,
        mut text: TextPreview,
        refinement: bool,
        state: &mut AppState,
    ) {
        if let Some(shown) = &self.outdated {
            let same_file = *shown == path;
            let first_page = |old: &&TextPreview| same_file && old.first_line == 1;
            if let Some(old) = self.text.as_ref().filter(first_page) {
                self.changed_line = first_change(&old.lines, &text.lines, |_| true);
                text.scroll = old.scroll.min(text.lines.len().saturating_sub(1));
            }
            self.drop_outdated();
        } else if let Some(position) = self.pending_text_position.take() {
            text.scroll = match position {
                TextPagePosition::Offset(offset) => offset,
                TextPagePosition::Line(line) => line.saturating_sub(text.first_line) as usize,
                TextPagePosition::Bottom => text.lines.len().saturating_sub(1),
            }
            .min(text.lines.len().saturating_sub(1));
        } else if refinement {
            // Input may have scrolled the plain page while syntax was replayed.
            if let Some(current) = &self.text {
                text.scroll = current.scroll.min(text.lines.len().saturating_sub(1));
            }
        }
        if let ViewMode::Preview { scroll } = &mut state.mode {
            *scroll = text.scroll;
        }
        self.preview_cache
            .insert(path, CachedPreview::Text(text.clone()));
        self.text = Some(text);
    }

    /// Load hex preview as fallback for PDF files
    fn load_hex_fallback(&mut self, path: &std::path::Path, state: &mut AppState) {
        match HexPreview::load(path) {
            Ok(hex) => {
                self.hex = Some(hex);
                self.text = None;
                self.image = None;
                self.dir_info = None;
                self.diff = None;
                self.archive = None;
                self.pdf = None;
                self.custom = None;
            }
            Err(e) => {
                state.set_message(format!("Failed: preview - {}", e));
                self.clear_all();
            }
        }
    }

    pub fn has_content(&self) -> bool {
        self.text.is_some()
            || self.image.is_some()
            || self.dir_info.is_some()
            || self.hex.is_some()
            || self.archive.is_some()
            || self.pdf.is_some()
            || self.diff.is_some()
            || self.custom.is_some()
            || self.video.is_some()
    }

    /// This should be called every iteration of the main event loop.
    /// Returns true if any preview was updated (caller should set needs_redraw).
    pub fn poll_preview_result(
        &mut self,
        image_picker: &mut Option<Picker>,
        state: &mut AppState,
    ) -> bool {
        let mut changed = false;

        if let Some(response) = self.preview_worker.try_recv() {
            // Last-request-wins: ignore stale results
            if response.serial == self.pending_serial
                && self.last_path.as_ref() == Some(&response.path)
            {
                self.is_loading = false;
                match response.payload {
                    Ok(payload) => {
                        match payload {
                            PreviewPayload::Text(tp) => {
                                self.apply_text_preview(
                                    response.path,
                                    tp,
                                    response.refinement,
                                    state,
                                );
                            }
                            PreviewPayload::Diff(dp) => self.apply_diff(response.path, dp),
                            PreviewPayload::Directory(di) => {
                                self.drop_outdated();
                                self.preview_cache
                                    .insert(response.path, CachedPreview::Directory(di.clone()));
                                self.dir_info = Some(di);
                            }
                            PreviewPayload::Archive(ap) => {
                                self.drop_outdated();
                                self.preview_cache
                                    .insert(response.path, CachedPreview::Archive(ap.clone()));
                                self.archive = Some(ap);
                            }
                            PreviewPayload::VideoMeta(metadata) => {
                                self.drop_outdated();
                                let path = self.last_path.clone().unwrap();
                                let mut video_preview = VideoPreview::new(&path, metadata);

                                match extract_thumbnail(&path) {
                                    Ok(thumb_path) => {
                                        if self.image_loader.request(thumb_path.clone()) {
                                            self.loading_video_thumbnail = Some(thumb_path);
                                        }
                                    }
                                    Err(e) => {
                                        video_preview.thumbnail_error =
                                            Some(format!("Failed to extract: {}", e));
                                    }
                                }

                                self.video = Some(video_preview);
                            }
                        }
                        changed = true;
                    }
                    Err(msg) => {
                        // Diff failure falls back to text
                        if msg == "No diff available" {
                            self.is_loading = true;
                            self.pending_serial = self.preview_worker.request(
                                self.last_path.as_ref().unwrap().clone(),
                                PreviewKind::Text,
                                None,
                                None,
                            );
                        } else if msg.starts_with("Video preview requires") {
                            self.drop_outdated();
                            state.set_message(msg);
                            if let Some(ref path) = self.last_path.clone() {
                                self.load_hex_fallback(path, state);
                            }
                            changed = true;
                        } else {
                            self.drop_outdated();
                            state.set_message(msg);
                            // For video meta errors, fall back to hex
                            if let Some(ref path) = self.last_path.clone() {
                                if is_video_file(path) {
                                    self.load_hex_fallback(path, state);
                                }
                            }
                            changed = true;
                        }
                    }
                }
            }
        }

        if let Some(result) = self.image_loader.try_recv() {
            if self.loading_image_path.as_ref() == Some(&result.path) {
                self.loading_image_path = None;

                match result.result {
                    Ok(dyn_img) => {
                        if let Some(ref mut picker) = image_picker {
                            let (width, height) = dyn_img.dimensions();
                            let protocol = picker.new_resize_protocol(dyn_img);
                            self.image = Some(ImagePreview {
                                width,
                                height,
                                protocol,
                            });
                            changed = true;
                        }
                    }
                    Err(e) => {
                        state.set_message(format!("Failed: preview - {}", e));
                    }
                }
            } else if self.loading_video_thumbnail.as_ref() == Some(&result.path) {
                if let Some(ref mut video) = self.video {
                    match result.result {
                        Ok(dyn_img) => {
                            if let Some(ref mut picker) = image_picker {
                                let (width, height) = dyn_img.dimensions();
                                let protocol = picker.new_resize_protocol(dyn_img);
                                video.thumbnail = Some(ImagePreview {
                                    width,
                                    height,
                                    protocol,
                                });
                                self.loading_video_thumbnail = None;
                                changed = true;
                            }
                        }
                        Err(e) => {
                            video.thumbnail_error = Some(format!("Load failed: {}", e));
                            self.loading_video_thumbnail = None;
                        }
                    }
                }
            }
        }

        changed
    }

    pub fn is_loading_image(&self) -> bool {
        self.loading_image_path.is_some() || self.loading_video_thumbnail.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn video_preview(path: &std::path::Path) -> VideoPreview {
        VideoPreview::new(
            path,
            crate::app::video::VideoMetadata {
                duration: std::time::Duration::from_secs(1),
                resolution: (16, 16),
                codec: "H264".to_string(),
                audio_codec: None,
                file_size: 128,
                frame_rate: Some(25.0),
                bitrate: None,
            },
        )
    }

    #[test]
    fn syntax_refinement_keeps_scroll_and_pending_page_position() {
        let temp = tempdir().unwrap();
        let path = temp.path().join("source.rs");
        let mut preview = PreviewState::new();
        let mut state = AppState::new(temp.path().to_owned());
        state.mode = ViewMode::Preview { scroll: 0 };
        let text = TextPreview::new(&"line\n".repeat(100));
        preview.pending_text_position = Some(TextPagePosition::Offset(30));
        // The worker may finish syntax before the plain response is consumed.
        preview.apply_text_preview(path.clone(), text.clone(), true, &mut state);
        assert_eq!(preview.text.as_ref().unwrap().scroll, 30);
        // Later style updates must not undo input on the visible plain page.
        preview.text.as_mut().unwrap().scroll = 45;
        preview.apply_text_preview(path, text, true, &mut state);
        assert_eq!(preview.text.as_ref().unwrap().scroll, 45);
        assert_eq!(state.mode, ViewMode::Preview { scroll: 45 });
    }

    #[test]
    fn switching_from_video_to_binary_discards_video() {
        let temp = tempdir().unwrap();
        let video = temp.path().join("video.mp4");
        let binary = temp.path().join("data.bin");
        fs::write(&binary, [0, 1, 2, 3]).unwrap();

        let mut preview = PreviewState::new();
        preview.last_path = Some(video.clone());
        preview.video = Some(video_preview(&video));
        let mut state = AppState::new(temp.path().to_path_buf());

        preview.update(Some(&binary), &mut None, &mut state);

        assert!(preview.hex.is_some());
        assert!(
            preview.video.is_none(),
            "previous video must not hide the binary preview"
        );
        assert_eq!(preview.last_path.as_ref(), Some(&binary));
    }

    #[test]
    fn switching_from_video_to_cached_text_discards_video() {
        let temp = tempdir().unwrap();
        let video = temp.path().join("video.mp4");
        let text = temp.path().join("file.txt");
        fs::write(&text, "cached text").unwrap();

        let mut preview = PreviewState::new();
        preview.last_path = Some(video.clone());
        preview.video = Some(video_preview(&video));
        preview.preview_cache.insert(
            text.clone(),
            CachedPreview::Text(
                TextPreview::from_window(
                    crate::render::preview::window::read_window(&text, None, &|| false).unwrap(),
                    &text,
                    &|| false,
                )
                .unwrap(),
            ),
        );
        let mut state = AppState::new(temp.path().to_path_buf());

        preview.update(Some(&text), &mut None, &mut state);

        assert!(preview.text.is_some());
        assert!(
            !preview.is_loading,
            "cached content should be immediately available"
        );
        assert!(preview.video.is_none());
    }

    #[test]
    fn updating_same_video_preserves_preview() {
        let temp = tempdir().unwrap();
        let video = temp.path().join("video.mp4");
        let mut preview = PreviewState::new();
        preview.last_path = Some(video.clone());
        preview.video = Some(video_preview(&video));
        let mut state = AppState::new(temp.path().to_path_buf());

        preview.update(Some(&video), &mut None, &mut state);

        assert!(preview.video.is_some());
        assert!(!preview.is_loading);
    }

    #[test]
    fn changing_path_cancels_pending_image_result() {
        let temp = tempdir().unwrap();
        let image = temp.path().join("image.png");
        let text = temp.path().join("file.txt");
        fs::write(&image, "not a real image").unwrap();
        fs::write(&text, "text").unwrap();

        let mut preview = PreviewState::new();
        let mut picker = None;
        let mut state = AppState::new(temp.path().to_path_buf());
        preview.update(Some(&image), &mut picker, &mut state);
        assert_eq!(preview.loading_image_path.as_ref(), Some(&image));

        preview.update(Some(&text), &mut picker, &mut state);
        assert!(preview.loading_image_path.is_none());
        assert_eq!(preview.last_path.as_ref(), Some(&text));
    }

    #[test]
    fn text_with_an_unlisted_extension_gets_a_text_preview() {
        let temp = tempdir().unwrap();
        let csv = temp.path().join("jobs.csv");
        fs::write(&csv, "id,name\n1,build\n").unwrap();

        let mut preview = PreviewState::new();
        let mut state = AppState::new(temp.path().to_path_buf());
        preview.update(Some(&csv), &mut None, &mut state);
        wait_for_text(&mut preview, &mut state);

        assert_eq!(preview.text.as_ref().unwrap().lines, ["id,name", "1,build"]);
        assert!(preview.hex.is_none());
    }

    #[test]
    fn ascii_pdf_is_not_mistaken_for_text() {
        let temp = tempdir().unwrap();
        let pdf = temp.path().join("doc.pdf");
        fs::write(&pdf, "%PDF-1.4\n").unwrap();

        let mut preview = PreviewState::new();
        let mut state = AppState::new(temp.path().to_path_buf());
        preview.update(Some(&pdf), &mut None, &mut state);

        assert!(preview.text.is_none());
    }

    #[test]
    fn invalidate_discards_current_preview_identity() {
        let mut preview = PreviewState::new();
        preview.last_path = Some(PathBuf::from("file.txt"));
        preview.is_loading = true;

        preview.invalidate();

        assert!(preview.last_path.is_none());
        assert!(!preview.is_loading);
        assert!(!preview.has_content());
    }

    #[test]
    fn a_refresh_keeps_the_content_and_the_position_until_the_new_version_is_there() {
        let temp = tempdir().unwrap();
        let path = temp.path().join("notes.txt");
        let lines: Vec<String> = (1..=200).map(|i| format!("line {i}")).collect();
        fs::write(&path, lines.join("\n")).unwrap();
        let mut preview = PreviewState::new();
        let mut state = AppState::new(temp.path().to_path_buf());
        preview.update(Some(&path), &mut None, &mut state);
        wait_for_text(&mut preview, &mut state);
        preview.text.as_mut().unwrap().scroll = 90;

        let mut changed = lines.clone();
        changed.insert(150, "new line".to_string());
        fs::write(&path, changed.join("\n")).unwrap();
        preview.refresh();
        preview.update(Some(&path), &mut None, &mut state);
        assert!(preview.is_loading);
        assert_eq!(preview.text.as_ref().unwrap().lines, lines);
        wait_for_text(&mut preview, &mut state);

        let text = preview.text.as_ref().unwrap();
        assert_eq!(text.lines, changed);
        assert_eq!(text.scroll, 90);
        // Only following the AI moves to the change, and only when needed.
        preview.scroll_to_change(30);
        assert_eq!(preview.text.as_ref().unwrap().scroll, 140);
        preview.scroll_to_change(30);
        assert_eq!(preview.text.as_ref().unwrap().scroll, 140);
    }

    #[test]
    fn a_refresh_with_another_focused_file_shows_only_that_file() {
        let temp = tempdir().unwrap();
        let first = temp.path().join("first.txt");
        let second = temp.path().join("second.txt");
        fs::write(&first, "first").unwrap();
        fs::write(&second, "second").unwrap();
        let mut preview = PreviewState::new();
        let mut state = AppState::new(temp.path().to_path_buf());
        preview.update(Some(&first), &mut None, &mut state);
        wait_for_text(&mut preview, &mut state);

        preview.refresh();
        preview.update(Some(&second), &mut None, &mut state);

        assert!(preview.text.is_none());
        wait_for_text(&mut preview, &mut state);
        assert_eq!(preview.text.as_ref().unwrap().lines, ["second"]);
    }

    #[test]
    fn a_switch_shows_the_old_file_until_the_new_one_is_there() {
        let temp = tempdir().unwrap();
        let first = temp.path().join("first.txt");
        let second = temp.path().join("second.txt");
        fs::write(&first, "a\n".repeat(50)).unwrap();
        fs::write(&second, "second").unwrap();
        let mut preview = PreviewState::new();
        let mut state = AppState::new(temp.path().to_path_buf());
        preview.update(Some(&first), &mut None, &mut state);
        wait_for_text(&mut preview, &mut state);
        preview.text.as_mut().unwrap().scroll = 20;

        preview.switch();
        preview.update(Some(&second), &mut None, &mut state);
        assert_eq!(preview.outdated_path(), Some(&first));
        assert_eq!(preview.text.as_ref().unwrap().lines.len(), 50);
        // A watched change meanwhile must not make it the second file's text.
        preview.refresh();
        preview.update(Some(&second), &mut None, &mut state);
        assert_eq!(preview.text.as_ref().unwrap().lines.len(), 50);
        wait_for_text(&mut preview, &mut state);

        assert_eq!(preview.outdated_path(), None);
        let text = preview.text.as_ref().unwrap();
        assert_eq!(
            (text.lines.as_slice(), text.scroll),
            (&["second".to_string()][..], 0)
        );
    }

    #[test]
    fn the_first_change_in_a_diff_is_not_its_header() {
        let old = [
            DiffLine::HunkHeader("@@ -1,2 +1,3 @@".into()),
            DiffLine::Added("a".into()),
            DiffLine::Context("b".into()),
        ];
        let new = [
            DiffLine::HunkHeader("@@ -1,2 +1,4 @@".into()),
            DiffLine::Added("a".into()),
            DiffLine::Context("b".into()),
            DiffLine::Added("c".into()),
        ];
        let mut preview = PreviewState::new();
        let with_lines = |lines: &[DiffLine]| {
            DiffPreview::new(crate::git::FileDiff {
                lines: lines.to_vec(),
                ..Default::default()
            })
        };
        preview.apply_diff("f".into(), with_lines(&old));
        assert_eq!(preview.changed_line, None);
        preview.outdated = Some("f".into());
        preview.apply_diff("f".into(), with_lines(&new));
        assert_eq!(preview.changed_line, Some(3));
    }

    fn wait_for_text(preview: &mut PreviewState, state: &mut AppState) {
        let start = std::time::Instant::now();
        while preview.is_loading {
            preview.poll_preview_result(&mut None, state);
            assert!(
                start.elapsed() < std::time::Duration::from_secs(5),
                "text window timed out"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(preview.text.is_some());
    }

    #[test]
    fn text_navigation_crosses_windows_and_returns_to_top_and_bottom() {
        let temp = tempdir().unwrap();
        let path = temp.path().join("many.txt");
        fs::write(
            &path,
            (1..=600)
                .map(|line| format!("line {line}\n"))
                .collect::<String>(),
        )
        .unwrap();
        let mut preview = PreviewState::new();
        let mut state = AppState::new(temp.path().to_path_buf());
        preview.update(Some(&path), &mut None, &mut state);
        wait_for_text(&mut preview, &mut state);
        assert_eq!(preview.text.as_ref().unwrap().first_line, 1);
        preview.text.as_mut().unwrap().scroll = 255;
        assert!(preview.handle_text_navigation(&KeyAction::PreviewScrollDown, &mut state));
        wait_for_text(&mut preview, &mut state);
        assert_eq!(preview.text.as_ref().unwrap().first_line, 257);
        assert!(preview.handle_text_navigation(&KeyAction::PreviewScrollUp, &mut state));
        wait_for_text(&mut preview, &mut state);
        let text = preview.text.as_ref().unwrap();
        assert_eq!(text.first_line + text.scroll as u64, 256);
        assert!(preview.handle_text_navigation(&KeyAction::PreviewToBottom, &mut state));
        wait_for_text(&mut preview, &mut state);
        let text = preview.text.as_ref().unwrap();
        assert_eq!(text.first_line + text.scroll as u64, 600);
        assert!(preview.handle_text_navigation(&KeyAction::PreviewToTop, &mut state));
        wait_for_text(&mut preview, &mut state);
        assert_eq!(preview.text.as_ref().unwrap().first_line, 1);
        assert_eq!(preview.text.as_ref().unwrap().scroll, 0);
    }

    #[test]
    fn top_navigation_supersedes_pending_bottom_from_first_page() {
        let temp = tempdir().unwrap();
        let path = temp.path().join("many.txt");
        fs::write(&path, "line\n".repeat(100_000)).unwrap();
        let mut preview = PreviewState::new();
        let mut state = AppState::new(temp.path().to_path_buf());
        preview.update(Some(&path), &mut None, &mut state);
        wait_for_text(&mut preview, &mut state);
        assert_eq!(
            preview
                .text
                .as_ref()
                .unwrap()
                .anchor
                .as_ref()
                .unwrap()
                .byte_offset,
            0
        );
        assert!(preview.handle_text_navigation(&KeyAction::PreviewToBottom, &mut state));
        let bottom_serial = preview.pending_serial;
        assert!(preview.is_loading);
        assert!(preview.handle_text_navigation(&KeyAction::PreviewToTop, &mut state));
        assert!(preview.pending_serial > bottom_serial);
        wait_for_text(&mut preview, &mut state);
        assert_eq!(preview.text.as_ref().unwrap().first_line, 1);
        assert_eq!(preview.text.as_ref().unwrap().scroll, 0);
    }

    #[test]
    fn explicit_match_bypasses_other_previews_and_clear_cancels_worker() {
        let temp = tempdir().unwrap();
        let path = temp.path().join("content.txt");
        fs::write(&path, "first\nsecond target\nlast").unwrap();
        let anchor = TextAnchor {
            line_number: 2,
            byte_offset: 6,
            stamp: crate::render::preview::window::FileStamp::capture(&path).unwrap(),
        };
        let mut preview = PreviewState::new();
        let mut state = AppState::new(temp.path().to_path_buf());
        preview.open_content_match(path.clone(), anchor, 13, &mut state);
        wait_for_text(&mut preview, &mut state);
        assert_eq!(preview.text.as_ref().unwrap().first_line, 2);
        assert!(preview.text.as_ref().unwrap().lines[0].contains("target"));
        assert!(matches!(state.mode, ViewMode::Preview { .. }));
        preview.pending_serial =
            preview
                .preview_worker
                .request(path, PreviewKind::Text, None, None);
        preview.clear_all();
        std::thread::sleep(std::time::Duration::from_millis(10));
        assert!(preview.preview_worker.try_recv().is_none());
        assert!(!preview.has_content());
    }
}
