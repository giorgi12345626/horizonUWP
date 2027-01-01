//! Customizable software mouse cursor for Xbox Series X|S UWP.
//!
//! Built-in pixel-art presets (`builtin:pc_arrow`, `builtin:dark_arrow`, `builtin:pixel_arrow`,
//! `builtin:crosshair`) and user-supplied `.png` files under `LocalState\cursors\` (`file:<name>`).
//! When left empty (`""` = `Xbox System`) or if a user file fails validation/decoding, this module
//! stays inactive so the native Xbox hardware cursor continues to operate normally.
//!
//! This module is strictly for USB mouse input; Horizon's gamepad virtual `+` cursor
//! (`pad_cursor::SPRITE`) and controller navigation remain completely independent.

use crate::hud::{HudBatch, decode_bytes, pictures::Picture, png_bytes_size};
use std::{fs, path::Path, sync::Arc};

/// Subdirectory inside the game folder (`LocalState`) where users place custom `.png` cursors.
pub const DIR: &str = "cursors";

/// Hard limit on custom cursor `.png` file size on disk (4 MiB).
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Hard limit on decoded custom cursor width and height in pixels.
const MAX_IMAGE_DIM: u32 = 512;
/// Textures above this pixel dimension use linear filtering; pixel-art (<= 32 px) uses nearest.
const PIXEL_ART_MAX_DIM: u32 = 32;
/// Target physical heights for `Small` (0), `Normal` (1), and `Large` (2).
const TARGET_PHYS_HEIGHTS: [f32; 3] = [20.0, 28.0, 38.0];
/// Minimum drawn height in GUI pixels so the pointer stays readable at extreme GUI scales.
const MIN_GUI_HEIGHT: f32 = 6.0;

struct LoadedCursor {
    picture: Arc<Picture>,
    hotspot: (f32, f32),
    aspect: f32,
}

/// Cached active software mouse cursor for Xbox UWP.
#[derive(Default)]
pub struct UwpMouseCursor {
    loaded_key: Option<String>,
    loaded: Option<LoadedCursor>,
}

impl UwpMouseCursor {
    /// Whether a custom software cursor is validly loaded and replacing the Xbox OS cursor.
    #[inline]
    pub fn is_active(&self) -> bool {
        self.loaded.is_some()
    }

    /// Force the next [`Self::sync`] call to re-read the selected cursor (e.g. after reopening
    /// Mouse Settings when a user may have overwritten a `.png` via Device Portal).
    pub fn invalidate(&mut self) {
        self.loaded_key = None;
    }

    /// Synchronize the loaded cursor texture with the persisted `extras.mouse_cursor` key.
    /// Returns `true` when a custom software cursor is active (so the OS cursor should be hidden).
    pub fn sync(&mut self, game_dir: &Path, key: &str) -> bool {
        if self.loaded_key.as_deref() == Some(key) {
            return self.loaded.is_some();
        }
        self.loaded_key = Some(key.to_owned());
        self.loaded = match key {
            "" => None,
            "builtin:pc_arrow" => Some(builtin_pc_arrow()),
            "builtin:dark_arrow" => Some(builtin_dark_arrow()),
            "builtin:pixel_arrow" => Some(builtin_pixel_arrow()),
            "builtin:crosshair" => Some(builtin_crosshair()),
            other if other.starts_with("file:") => load_user_png(game_dir, &other[5..]),
            other => {
                log::warn!(
                    "Horizon UWP: unknown mouse cursor '{other}', falling back to Xbox System"
                );
                None
            }
        };
        self.loaded.is_some()
    }

    /// Draw the loaded custom cursor on the topmost 2D HUD batch at GUI coordinates `pos`.
    pub fn draw(&self, batch: &mut HudBatch, pos: (f32, f32), size_idx: u8) {
        let Some(cursor) = &self.loaded else {
            return;
        };
        let phys_h = TARGET_PHYS_HEIGHTS[usize::from(size_idx.min(2))];
        let scale = batch.scale.max(1.0);
        let h = (phys_h / scale).max(MIN_GUI_HEIGHT);
        let w = (h * cursor.aspect).max(1.0);
        let x = pos.0 - w * cursor.hotspot.0;
        let y = pos.1 - h * cursor.hotspot.1;
        batch.custom_picture(&cursor.picture, x, y, w, h, u32::MAX);
    }
}

/// Ensure `LocalState\cursors\` exists (using plain `std::fs`, never `cap_std` or
/// `fs::canonicalize`) and return sorted safe `.png` filenames inside it.
pub fn list_cursor_files(game_dir: &Path) -> Vec<String> {
    let dir = game_dir.join(DIR);
    if let Err(err) = fs::create_dir_all(&dir) {
        log::warn!(
            "Horizon UWP: could not create cursors directory {}: {err}",
            dir.display()
        );
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if is_safe_png_filename(&name) {
            files.push(name);
        }
    }
    files.sort_by(|a, b| {
        a.to_ascii_lowercase()
            .cmp(&b.to_ascii_lowercase())
            .then_with(|| a.cmp(b))
    });
    files
}

/// Strictly accept direct `.png` filenames without path separators or traversal segments.
fn is_safe_png_filename(name: &str) -> bool {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.contains('\0')
        || name.contains(':')
    {
        return false;
    }
    name.len() > 4 && name[name.len() - 4..].eq_ignore_ascii_case(".png")
}

fn load_user_png(game_dir: &Path, filename: &str) -> Option<LoadedCursor> {
    if !is_safe_png_filename(filename) {
        log::warn!(
            "Horizon UWP: rejected unsafe cursor filename '{filename}', falling back to Xbox System"
        );
        return None;
    }
    let path = game_dir.join(DIR).join(filename);
    let meta = match fs::metadata(&path) {
        Ok(m) if m.is_file() => m,
        Ok(_) => {
            log::warn!(
                "Horizon UWP: cursor '{}' is not a regular file, falling back to Xbox System",
                path.display()
            );
            return None;
        }
        Err(err) => {
            log::warn!(
                "Horizon UWP: could not stat cursor '{}': {err}, falling back to Xbox System",
                path.display()
            );
            return None;
        }
    };
    if meta.len() == 0 || meta.len() > MAX_FILE_BYTES {
        log::warn!(
            "Horizon UWP: cursor '{}' size {} bytes exceeds 4 MiB limit (or is empty), falling back to Xbox System",
            filename,
            meta.len()
        );
        return None;
    }
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(err) => {
            log::warn!(
                "Horizon UWP: could not read cursor '{}': {err}, falling back to Xbox System",
                filename
            );
            return None;
        }
    };
    if bytes.len() as u64 > MAX_FILE_BYTES {
        log::warn!(
            "Horizon UWP: cursor '{}' exceeded 4 MiB on read, falling back to Xbox System",
            filename
        );
        return None;
    }
    if let Some((w, h)) = png_bytes_size(&bytes)
        && (w == 0 || h == 0 || w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM)
    {
        log::warn!(
            "Horizon UWP: cursor '{}' header dimensions {w}x{h} exceed {MAX_IMAGE_DIM}x{MAX_IMAGE_DIM}, falling back to Xbox System",
            filename
        );
        return None;
    }
    let (w, h, pixels) = match decode_bytes(&bytes) {
        Ok(decoded) => decoded,
        Err(err) => {
            log::warn!(
                "Horizon UWP: failed to decode cursor '{}': {err}, falling back to Xbox System",
                filename
            );
            return None;
        }
    };
    if w == 0
        || h == 0
        || w > MAX_IMAGE_DIM
        || h > MAX_IMAGE_DIM
        || pixels.len() != w as usize * h as usize * 4
    {
        log::warn!(
            "Horizon UWP: cursor '{}' decoded dimensions {w}x{h} invalid or exceed {MAX_IMAGE_DIM}x{MAX_IMAGE_DIM}, falling back to Xbox System",
            filename
        );
        return None;
    }
    let stem = &filename[..filename.len() - 4];
    let centered = stem.len() >= 7 && stem[stem.len() - 7..].eq_ignore_ascii_case("_center");
    let hotspot = if centered { (0.5, 0.5) } else { (0.0, 0.0) };
    let linear = w > PIXEL_ART_MAX_DIM || h > PIXEL_ART_MAX_DIM;
    Some(LoadedCursor {
        picture: Picture::from_rgba(w, h, pixels, linear),
        hotspot,
        aspect: w as f32 / h as f32,
    })
}

fn rasterize_bitmap(
    rows: &[&str],
    hotspot: (f32, f32),
    palette: impl Fn(u8) -> [u8; 4],
) -> LoadedCursor {
    let height = rows.len() as u32;
    let width = rows.first().map_or(0, |r| r.len() as u32);
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for row in rows {
        debug_assert_eq!(row.len() as u32, width);
        for &ch in row.as_bytes() {
            pixels.extend_from_slice(&palette(ch));
        }
    }
    LoadedCursor {
        picture: Picture::from_rgba(width, height, pixels, false),
        hotspot,
        aspect: width as f32 / height as f32,
    }
}

/// Classic 12x18 crisp white PC pointer with 1 px black outline (hotspot at tip 0,0).
const CLASSIC_ARROW_ROWS: &[&str] = &[
    "K...........",
    "KK..........",
    "KWK.........",
    "KWWK........",
    "KWWWK.......",
    "KWWWWK......",
    "KWWWWWK.....",
    "KWWWWWWK....",
    "KWWWWWWWK...",
    "KWWWWWWWWK..",
    "KWWWWWWWWWK.",
    "KWWWWWWKKKKK",
    "KWWWKWWK....",
    "KWWK.KWWK...",
    "KWK..KWWK...",
    "KK....KWWK..",
    "K.....KWWK..",
    ".......KK...",
];

fn builtin_pc_arrow() -> LoadedCursor {
    rasterize_bitmap(CLASSIC_ARROW_ROWS, (0.0, 0.0), |ch| match ch {
        b'K' => [0, 0, 0, 255],
        b'W' => [255, 255, 255, 255],
        _ => [0, 0, 0, 0],
    })
}

fn builtin_dark_arrow() -> LoadedCursor {
    rasterize_bitmap(CLASSIC_ARROW_ROWS, (0.0, 0.0), |ch| match ch {
        b'K' => [255, 255, 255, 255],
        b'W' => [22, 22, 26, 255],
        _ => [0, 0, 0, 0],
    })
}

/// 16x16 shaded blocky pixel-art pointer inspired by Minecraft UI (hotspot at tip 0,0).
fn builtin_pixel_arrow() -> LoadedCursor {
    const ROWS: &[&str] = &[
        "KK..............",
        "KWK.............",
        "KWWK............",
        "KWWLK...........",
        "KWWLLK..........",
        "KWWLLLK.........",
        "KWWLLLGK........",
        "KWWLLLGGK.......",
        "KWWLLLGGGK......",
        "KWWLLLGGGGK.....",
        "KWWLLKKKKKK.....",
        "KWWKKWGK........",
        "KWK.KWWGK.......",
        "KK...KWWGK......",
        "......KWGK......",
        ".......KK.......",
    ];
    rasterize_bitmap(ROWS, (0.0, 0.0), |ch| match ch {
        b'K' => [20, 20, 24, 255],
        b'W' => [255, 255, 255, 255],
        b'L' => [216, 220, 226, 255],
        b'G' => [152, 158, 168, 255],
        _ => [0, 0, 0, 0],
    })
}

/// 17x17 thin outlined precision crosshair (hotspot centered at 0.5, 0.5).
fn builtin_crosshair() -> LoadedCursor {
    const ROWS: &[&str] = &[
        ".......KKK.......",
        ".......KWK.......",
        ".......KWK.......",
        ".......KWK.......",
        ".......KWK.......",
        ".......KWK.......",
        ".......KWK.......",
        "KKKKKKKKWKKKKKKKK",
        "KWWWWWWWWWWWWWWWK",
        "KKKKKKKKWKKKKKKKK",
        ".......KWK.......",
        ".......KWK.......",
        ".......KWK.......",
        ".......KWK.......",
        ".......KWK.......",
        ".......KWK.......",
        ".......KKK.......",
    ];
    rasterize_bitmap(ROWS, (0.5, 0.5), |ch| match ch {
        b'K' => [0, 0, 0, 255],
        b'W' => [255, 255, 255, 255],
        _ => [0, 0, 0, 0],
    })
}
