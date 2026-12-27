//! The desktop wallpaper, for the blurred glass of the window's frame ([`crate::glass`]).
//!
//! Windows keeps the picture it displays in the user's `Themes` folder, and how it places it in
//! the registry. The picture is only given to the page, through the `vocal-media` protocol.

use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::Serialize;

/// Path of the picture in the `vocal-media` protocol; a version follows, against caches.
pub const MEDIA_PATH: &str = "/wallpaper/";

/// Largest picture read.
const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// How the picture is placed on each screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Placement {
    Fill,
    Fit,
    Stretch,
    Center,
    Tile,
    /// One picture across all the screens.
    Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Wallpaper {
    /// Changes with the picture; `None`: the desktop is a plain color.
    pub version: Option<String>,
    pub placement: Placement,
    /// Color around or instead of the picture, `#rrggbb`.
    pub color: String,
}

/// What the registry says of the desktop.
#[derive(Debug, Default)]
struct Desktop {
    wallpaper: String,
    style: String,
    tile: String,
    background: String,
}

/// The current wallpaper; `app_data`: the user's roaming application data.
pub fn current(app_data: &Path) -> Wallpaper {
    describe(&desktop(), version(&file(app_data)).ok())
}

/// The picture Windows displays, under the application data.
fn file(app_data: &Path) -> PathBuf {
    app_data.join(r"Microsoft\Windows\Themes\TranscodedWallpaper")
}

/// The picture and its type.
pub fn read(app_data: &Path) -> io::Result<(Vec<u8>, &'static str)> {
    let path = file(app_data);
    if std::fs::metadata(&path)?.len() > MAX_BYTES {
        return Err(io::Error::other("wallpaper too large"));
    }
    let bytes = std::fs::read(path)?;
    let mime = mime(&bytes).ok_or_else(|| io::Error::other("unknown picture format"))?;
    Ok((bytes, mime))
}

fn version(path: &Path) -> io::Result<String> {
    let metadata = std::fs::metadata(path)?;
    let modified = metadata
        .modified()?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    Ok(format!("{}-{}", modified.as_millis(), metadata.len()))
}

fn describe(desktop: &Desktop, version: Option<String>) -> Wallpaper {
    Wallpaper {
        version: version.filter(|_| !desktop.wallpaper.is_empty()),
        placement: placement(&desktop.style, &desktop.tile),
        color: color(&desktop.background),
    }
}

/// `WallpaperStyle` and `TileWallpaper` of `Control Panel\Desktop`.
fn placement(style: &str, tile: &str) -> Placement {
    match (style, tile) {
        ("0", "1") => Placement::Tile,
        ("0", _) => Placement::Center,
        ("2", _) => Placement::Stretch,
        ("6", _) => Placement::Fit,
        ("22", _) => Placement::Span,
        _ => Placement::Fill,
    }
}

/// `Background` of `Control Panel\Colors`, such as `0 99 177`; black if it is not valid.
fn color(background: &str) -> String {
    let parts: Vec<u8> = background
        .split_whitespace()
        .map_while(|part| part.parse().ok())
        .collect();
    let [r, g, b] = parts[..] else {
        return "#000000".to_owned();
    };
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn mime(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [b'B', b'M', ..] => Some("image/bmp"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    }
}

#[cfg(windows)]
fn desktop() -> Desktop {
    let read = |key: &str, name: &str| {
        windows_registry::CURRENT_USER
            .open(key)
            .and_then(|key| key.get_string(name))
            .unwrap_or_default()
    };
    const DESKTOP: &str = r"Control Panel\Desktop";
    Desktop {
        wallpaper: read(DESKTOP, "WallPaper"),
        style: read(DESKTOP, "WallpaperStyle"),
        tile: read(DESKTOP, "TileWallpaper"),
        background: read(r"Control Panel\Colors", "Background"),
    }
}

#[cfg(not(windows))]
fn desktop() -> Desktop {
    Desktop::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_follows_the_registry() {
        for (style, tile, expected) in [
            ("10", "0", Placement::Fill),
            ("6", "0", Placement::Fit),
            ("2", "0", Placement::Stretch),
            ("0", "0", Placement::Center),
            ("0", "1", Placement::Tile),
            ("22", "0", Placement::Span),
            ("", "", Placement::Fill),
        ] {
            assert_eq!(placement(style, tile), expected, "{style} {tile}");
        }
    }

    #[test]
    fn colors_are_checked() {
        assert_eq!(color("0 99 177"), "#0063b1");
        for bad in ["", "1 2", "1 2 3 4", "300 0 0", "red; x"] {
            assert_eq!(color(bad), "#000000", "{bad}");
        }
    }

    #[test]
    fn a_plain_color_desktop_has_no_picture() {
        let mut desktop = Desktop::default();
        let version = Some("1-2".to_owned());
        assert_eq!(describe(&desktop, version.clone()).version, None);
        desktop.wallpaper = r"C:\picture.jpg".to_owned();
        assert_eq!(describe(&desktop, version.clone()).version, version);
        assert_eq!(describe(&desktop, None).version, None);
    }

    #[test]
    fn only_pictures_are_served() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        assert!(read(dir.path()).is_err());
        std::fs::write(&path, b"<html>").unwrap();
        assert!(read(dir.path()).is_err());
        std::fs::write(&path, [0xff, 0xd8, 0xff, 0xe0]).unwrap();
        assert_eq!(read(dir.path()).unwrap().1, "image/jpeg");
        assert!(version(&path).unwrap().ends_with("-4"));
    }
}
