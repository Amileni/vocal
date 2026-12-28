//! Images in attachments (`docs/spec/06-security.md`, "Files and interface"; decisions D8
//! and D15 of the phase 3 plan).
//!
//! The sender detects the type from the bytes, removes metadata without re-encoding the
//! image and makes a WebP thumbnail. The receiver detects the type again and checks the
//! decoding limits before the application shows anything. Pure functions: no I/O.

use std::io::Cursor;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, imageops::FilterType};
use img_parts::Bytes;
use img_parts::{ImageEXIF, jpeg::Jpeg, png::Png, riff::RiffContent, webp::WebP};

use crate::E2eError;

/// Widest and tallest image the application decodes.
pub const MAX_SIDE: u32 = 8000;
/// Most frames of an animated GIF the application shows animated.
pub const MAX_FRAMES: usize = 5000;
/// Most bytes the decoded pixels may take (RGBA, all frames of a GIF).
pub const MAX_DECODED_BYTES: u64 = 256 * 1024 * 1024;
/// Longest side of a thumbnail.
pub const THUMBNAIL_SIDE: u32 = 800;
/// Longest side of a thumbnail that was too heavy at [`THUMBNAIL_SIDE`] (decision D8).
pub const SMALL_THUMBNAIL_SIDE: u32 = 400;
/// A thumbnail heavier than this is made again at [`SMALL_THUMBNAIL_SIDE`].
pub const MAX_THUMBNAIL_BYTES: usize = 300 * 1024;
/// Side of a profile picture.
pub const AVATAR_SIDE: u32 = 256;
/// Heaviest profile picture the server takes.
pub const MAX_AVATAR_BYTES: usize = 64 * 1024;
/// What shows through the transparent parts of a profile picture: a light grey.
pub const AVATAR_BACKGROUND: [u8; 3] = [0xEE, 0xF1, 0xF5];
/// JPEG quality of a profile picture, lowered until the picture is light enough.
const AVATAR_QUALITY: u8 = 85;
/// The type of bytes that are not recognised.
pub const OCTET_STREAM: &str = "application/octet-stream";

const JPEG: &str = "image/jpeg";
const PNG: &str = "image/png";
const WEBP: &str = "image/webp";
const GIF: &str = "image/gif";

/// The type of these bytes, from their content only (never from a file name).
pub fn detect_mime(bytes: &[u8]) -> &'static str {
    infer::get(bytes).map_or(OCTET_STREAM, |kind| kind.mime_type())
}

/// Whether the application may show a file of this type as an image. SVG, HTML and every
/// other type are only offered for download.
pub fn is_previewable(mime: &str) -> bool {
    matches!(mime, JPEG | PNG | WEBP | GIF)
}

/// A file ready to be encrypted and uploaded.
#[derive(Clone, PartialEq, Eq)]
pub struct Prepared {
    /// The bytes to send: an image without its metadata, any other file unchanged.
    pub bytes: Vec<u8>,
    /// Detected from the bytes.
    pub mime: &'static str,
    /// 0 when not an image, or when its header cannot be read.
    pub width: u32,
    pub height: u32,
    /// A GIF of more than one frame (decision D15).
    pub animated: bool,
    /// `None` when not an image or past the decoding limits.
    pub thumbnail: Option<Thumbnail>,
}

impl std::fmt::Debug for Prepared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The bytes are file content: never printed.
        f.debug_struct("Prepared")
            .field("size", &self.bytes.len())
            .field("mime", &self.mime)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("animated", &self.animated)
            .field("thumbnail", &self.thumbnail)
            .finish()
    }
}

/// A lossless WebP of [`THUMBNAIL_SIDE`] pixels at most, aspect ratio kept.
#[derive(Clone, PartialEq, Eq)]
pub struct Thumbnail {
    pub webp: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

impl std::fmt::Debug for Thumbnail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Thumbnail")
            .field("size", &self.webp.len())
            .field("width", &self.width)
            .field("height", &self.height)
            .finish()
    }
}

/// How the application may show a received file, decided from its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preview {
    /// Not an image the application shows: offered for download only.
    None,
    /// A still image (or a GIF of one frame), within the decoding limits.
    Still {
        mime: &'static str,
        width: u32,
        height: u32,
    },
    /// An animated GIF within the limits: shown animated (decision D15).
    Animated { width: u32, height: u32 },
    /// An image past a decoding limit, or an animated WebP or PNG (only GIFs are shown
    /// animated): only its thumbnail is shown.
    ThumbnailOnly,
}

/// Prepares a file for sending: detects its type, removes the metadata of a JPEG, PNG, WebP
/// or GIF without re-encoding it, and makes the thumbnail of an image.
///
/// A file that claims to be one of these images but cannot be read is refused
/// ([`E2eError::Malformed`]) rather than sent with its metadata; so is a GIF wider or taller
/// than [`MAX_SIDE`] ([`E2eError::ImageTooLarge`]).
pub fn prepare(bytes: Vec<u8>) -> Result<Prepared, E2eError> {
    let mime = detect_mime(&bytes);
    let (bytes, animated) = match mime {
        JPEG => (strip_jpeg(bytes)?, false),
        PNG => (strip_png(bytes)?, false),
        WEBP => (strip_webp(bytes)?, false),
        GIF => rewrite_gif(&bytes)?,
        _ => {
            return Ok(Prepared {
                bytes,
                mime,
                width: 0,
                height: 0,
                animated: false,
                thumbnail: None,
            });
        }
    };
    let (width, height) = dimensions(&bytes).unwrap_or((0, 0));
    // Past the limits the file is still sent, without a thumbnail.
    let thumbnail = thumbnail(&bytes).ok();
    Ok(Prepared {
        bytes,
        mime,
        width,
        height,
        animated,
        thumbnail,
    })
}

/// How a received file may be shown. Reads headers only: no pixel is decoded here.
pub fn inspect(bytes: &[u8]) -> Preview {
    let mime = detect_mime(bytes);
    if !is_previewable(mime) {
        return Preview::None;
    }
    if mime == GIF {
        return inspect_gif(bytes);
    }
    // Only GIFs are shown animated (decision D15): an animated WebP or PNG would be animated
    // by the webview with no frame limit, so only its thumbnail is shown.
    if is_animated_webp_or_png(mime, bytes) {
        return Preview::ThumbnailOnly;
    }
    match dimensions(bytes) {
        Ok((width, height)) if within_limits(width, height, 1) => Preview::Still {
            mime,
            width,
            height,
        },
        Ok(_) | Err(E2eError::ImageTooLarge) => Preview::ThumbnailOnly,
        Err(_) => Preview::None,
    }
}

/// Whether received thumbnail bytes may be shown: a WebP of [`THUMBNAIL_SIDE`] at most.
pub fn is_valid_thumbnail(bytes: &[u8]) -> bool {
    matches!(
        inspect(bytes),
        Preview::Still { mime: WEBP, width, height }
            if width <= THUMBNAIL_SIDE && height <= THUMBNAIL_SIDE
    )
}

fn is_animated_webp_or_png(mime: &str, bytes: &[u8]) -> bool {
    match mime {
        WEBP => WebP::from_bytes(Bytes::copy_from_slice(bytes)).map_or(true, |webp| {
            webp.has_chunk(*b"ANIM") || webp.has_chunk(*b"ANMF")
        }),
        PNG => Png::from_bytes(Bytes::copy_from_slice(bytes))
            .map_or(true, |png| png.chunk_by_type(*b"acTL").is_some()),
        _ => false,
    }
}

fn within_limits(width: u32, height: u32, frames: u64) -> bool {
    width <= MAX_SIDE
        && height <= MAX_SIDE
        && u64::from(width) * u64::from(height) * 4 * frames <= MAX_DECODED_BYTES
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODED_BYTES);
    limits
}

fn reader(bytes: &[u8]) -> Result<ImageReader<Cursor<&[u8]>>, E2eError> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| E2eError::Malformed)?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP | ImageFormat::Gif)
    ) {
        return Err(E2eError::Malformed);
    }
    reader.limits(limits());
    Ok(reader)
}

/// Width and height from the header, without decoding pixels.
fn dimensions(bytes: &[u8]) -> Result<(u32, u32), E2eError> {
    let decoder = reader(bytes)?
        .into_decoder()
        .map_err(|error| image_error(&error))?;
    Ok(decoder.dimensions())
}

fn image_error(error: &image::ImageError) -> E2eError {
    match error {
        image::ImageError::Limits(_) => E2eError::ImageTooLarge,
        _ => E2eError::Malformed,
    }
}

/// The pixels of an image (the first frame of a GIF), turned upright.
fn upright(bytes: &[u8]) -> Result<DynamicImage, E2eError> {
    let mut decoder = reader(bytes)?
        .into_decoder()
        .map_err(|error| image_error(&error))?;
    let (width, height) = decoder.dimensions();
    if !within_limits(width, height, 1) {
        return Err(E2eError::ImageTooLarge);
    }
    let orientation = decoder.orientation().map_err(|error| image_error(&error))?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|error| image_error(&error))?;
    image.apply_orientation(orientation);
    Ok(image)
}

/// The square of a picture kept for a profile, in pixels of the picture as it is shown
/// (turned upright).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub side: u32,
}

/// Makes a profile picture: a JPEG of [`AVATAR_SIDE`] pixels and [`MAX_AVATAR_BYTES`] at most,
/// without metadata.
pub fn prepare_avatar(bytes: &[u8], crop: Crop) -> Result<Vec<u8>, E2eError> {
    let image = upright(bytes)?;
    let inside = |start: u32, length: u32| {
        start
            .checked_add(crop.side)
            .is_some_and(|end| end <= length)
    };
    if crop.side == 0 || !inside(crop.x, image.width()) || !inside(crop.y, image.height()) {
        return Err(E2eError::BadCrop);
    }
    let square = image.crop_imm(crop.x, crop.y, crop.side, crop.side);
    // Before the resize: it would mix the colors hidden under transparent pixels.
    let square = DynamicImage::ImageRgb8(over_background(&square.to_rgba8()));
    let square = square
        .resize_exact(AVATAR_SIDE, AVATAR_SIDE, FilterType::Triangle)
        .to_rgb8();
    let mut quality = AVATAR_QUALITY;
    loop {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality)
            .encode_image(&square)
            .map_err(|_| E2eError::Malformed)?;
        if jpeg.len() <= MAX_AVATAR_BYTES {
            return Ok(jpeg);
        }
        quality = match quality {
            11.. => quality - 10,
            _ => return Err(E2eError::TooLarge),
        };
    }
}

fn over_background(image: &image::RgbaImage) -> image::RgbImage {
    image::RgbImage::from_fn(image.width(), image.height(), |x, y| {
        let [r, g, b, alpha] = image.get_pixel(x, y).0;
        let alpha = u32::from(alpha);
        let mix = |color: u8, behind: u8| {
            ((u32::from(color) * alpha + u32::from(behind) * (255 - alpha) + 127) / 255) as u8
        };
        let [br, bg, bb] = AVATAR_BACKGROUND;
        image::Rgb([mix(r, br), mix(g, bg), mix(b, bb)])
    })
}

/// Whether received bytes may be shown as a profile picture. Reads the header only.
pub fn is_valid_avatar(bytes: &[u8]) -> bool {
    bytes.len() <= MAX_AVATAR_BYTES
        && detect_mime(bytes) == JPEG
        && dimensions(bytes).is_ok_and(|size| size == (AVATAR_SIDE, AVATAR_SIDE))
}

/// The WebP thumbnail of an image.
fn thumbnail(bytes: &[u8]) -> Result<Thumbnail, E2eError> {
    let image = upright(bytes)?;
    let thumbnail = encode_thumbnail(&image, THUMBNAIL_SIDE)?;
    if thumbnail.webp.len() <= MAX_THUMBNAIL_BYTES {
        return Ok(thumbnail);
    }
    encode_thumbnail(&image, SMALL_THUMBNAIL_SIDE)
}

fn encode_thumbnail(image: &DynamicImage, side: u32) -> Result<Thumbnail, E2eError> {
    let small = if image.width() > side || image.height() > side {
        image.resize(side, side, FilterType::Triangle)
    } else {
        image.clone()
    };
    let rgba = small.to_rgba8();
    let mut webp = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut webp)
        .encode(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|_| E2eError::Malformed)?;
    Ok(Thumbnail {
        webp,
        width: rgba.width(),
        height: rgba.height(),
    })
}

// ------------------------------------------------------------------ metadata

/// EXIF orientation, the only metadata kept: without it a photo would show sideways.
const ORIENTATION_TAG: u16 = 0x0112;

/// The orientation (2 to 8) in an EXIF block (a TIFF structure), if it is not the default.
fn exif_orientation(exif: &[u8]) -> Option<u16> {
    let little = match exif.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let u16_at = |at: usize| -> Option<u16> {
        let b: [u8; 2] = exif.get(at..at + 2)?.try_into().ok()?;
        Some(if little {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    };
    let u32_at = |at: usize| -> Option<u32> {
        let b: [u8; 4] = exif.get(at..at + 4)?.try_into().ok()?;
        Some(if little {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    };
    let ifd = usize::try_from(u32_at(4)?).ok()?;
    let count = usize::from(u16_at(ifd)?);
    (0..count)
        .map(|i| ifd + 2 + i * 12)
        .find(|&entry| u16_at(entry) == Some(ORIENTATION_TAG))
        .and_then(|entry| u16_at(entry + 8))
        .filter(|orientation| (2..=8).contains(orientation))
}

/// A TIFF structure holding the orientation and nothing else.
fn orientation_only_exif(orientation: u16) -> Bytes {
    let mut tiff = Vec::with_capacity(26);
    tiff.extend_from_slice(b"MM\0*");
    tiff.extend_from_slice(&8u32.to_be_bytes()); // first IFD right after the header
    tiff.extend_from_slice(&1u16.to_be_bytes()); // one entry
    tiff.extend_from_slice(&ORIENTATION_TAG.to_be_bytes());
    tiff.extend_from_slice(&3u16.to_be_bytes()); // SHORT
    tiff.extend_from_slice(&1u32.to_be_bytes()); // one value
    tiff.extend_from_slice(&orientation.to_be_bytes());
    tiff.extend_from_slice(&[0, 0]);
    tiff.extend_from_slice(&0u32.to_be_bytes()); // no next IFD
    Bytes::from(tiff)
}

const APP0: u8 = 0xE0;
const APP2: u8 = 0xE2;
const APP14: u8 = 0xEE;
const COM: u8 = 0xFE;
const SOS: u8 = 0xDA;
const EOI: u8 = 0xD9;

/// Keeps what the decoder needs ([`keep_jpeg_segment`]), before and between scans; drops
/// every other APP segment (EXIF, XMP, MPF, makers' notes), comments, and anything after the
/// end of the image (the extra pictures of an MPF file carry their own EXIF).
fn strip_jpeg(bytes: Vec<u8>) -> Result<Vec<u8>, E2eError> {
    let mut jpeg = Jpeg::from_bytes(Bytes::from(bytes)).map_err(|_| E2eError::Malformed)?;
    let orientation = jpeg.exif().and_then(|exif| exif_orientation(&exif));
    let segments = std::mem::take(jpeg.segments_mut());
    for segment in segments {
        let marker = segment.marker();
        if !keep_jpeg_segment(marker, segment.contents()) {
            continue;
        }
        let segment = if marker == SOS && segment.has_entropy() {
            let contents = segment.contents().clone();
            let entropy_len = segment.len_with_entropy() - segment.len();
            let encoded = segment.encoder().bytes();
            let entropy = encoded.slice(encoded.len() - entropy_len..);
            let entropy = clean_scans(&entropy).ok_or(E2eError::Malformed)?;
            img_parts::jpeg::JpegSegment::new_with_entropy(marker, contents, Bytes::from(entropy))
        } else {
            segment
        };
        jpeg.segments_mut().push(segment);
    }
    if let Some(orientation) = orientation {
        jpeg.set_exif(Some(orientation_only_exif(orientation)));
    }
    Ok(jpeg.encoder().bytes().to_vec())
}

/// Whether a JPEG segment is kept: the JFIF header (APP0), the ICC colour profile (APP2
/// `ICC_PROFILE`) and the Adobe colour transform (APP14) are, other APP segments and comments
/// are not, nor is anything else that is not image data.
fn keep_jpeg_segment(marker: u8, contents: &[u8]) -> bool {
    match marker {
        APP0 | APP14 => true,
        APP2 => contents.starts_with(b"ICC_PROFILE\0"),
        0xE1..=0xEF | COM => false,
        _ => true,
    }
}

/// The bytes after the first scan header, up to the end of the image: the entropy-coded data
/// of every scan, and the segments between scans (progressive JPEG) that
/// [`keep_jpeg_segment`] keeps. Anything after the end of the image goes. `None` if the end
/// is missing.
fn clean_scans(entropy: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(entropy.len());
    let mut i = 0;
    while i < entropy.len() {
        if entropy[i] != 0xFF {
            let next = entropy[i..]
                .iter()
                .position(|&b| b == 0xFF)
                .map_or(entropy.len(), |at| i + at);
            out.extend_from_slice(&entropy[i..next]);
            i = next;
            continue;
        }
        let marker = *entropy.get(i + 1)?;
        match marker {
            // Stuffed byte and restart markers: still entropy-coded data.
            0x00 | 0xD0..=0xD7 => {
                out.extend_from_slice(&entropy[i..i + 2]);
                i += 2;
            }
            // Fill byte.
            0xFF => {
                out.push(0xFF);
                i += 1;
            }
            EOI => {
                out.extend_from_slice(&[0xFF, EOI]);
                return Some(out);
            }
            _ => {
                // A segment between scans (DHT, DQT, DRI, SOS, APPn, COM...).
                let length = entropy.get(i + 2..i + 4)?;
                let length = usize::from(u16::from_be_bytes([length[0], length[1]]));
                let end = i + 2 + length;
                let contents = entropy.get(i + 4..end)?;
                if keep_jpeg_segment(marker, contents) {
                    out.extend_from_slice(&entropy[i..end]);
                }
                i = end;
            }
        }
    }
    None
}

/// The chunks a PNG (or APNG) needs to look the same; text, EXIF, time and private chunks go.
const PNG_KEPT: [&[u8; 4]; 13] = [
    b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"sBIT",
    b"acTL", b"fcTL", b"fdAT",
];

fn strip_png(bytes: Vec<u8>) -> Result<Vec<u8>, E2eError> {
    let mut png = Png::from_bytes(Bytes::from(bytes)).map_err(|_| E2eError::Malformed)?;
    let orientation = png.exif().and_then(|exif| exif_orientation(&exif));
    png.chunks_mut()
        .retain(|chunk| PNG_KEPT.contains(&&chunk.kind()));
    if let Some(orientation) = orientation {
        png.set_exif(Some(orientation_only_exif(orientation)));
    }
    Ok(png.encoder().bytes().to_vec())
}

/// The chunks a WebP needs; EXIF, XMP and unknown chunks go.
const WEBP_KEPT: [&[u8; 4]; 7] = [
    b"VP8 ", b"VP8L", b"VP8X", b"ALPH", b"ANIM", b"ANMF", b"ICCP",
];
/// VP8X flags of the EXIF and XMP chunks.
const VP8X_METADATA: u8 = 0b0000_1100;

fn strip_webp(bytes: Vec<u8>) -> Result<Vec<u8>, E2eError> {
    let mut webp = WebP::from_bytes(Bytes::from(bytes)).map_err(|_| E2eError::Malformed)?;
    webp.chunks_mut()
        .retain(|chunk| WEBP_KEPT.contains(&&chunk.id()));
    for chunk in webp.chunks_mut() {
        if &chunk.id() == b"VP8X"
            && let RiffContent::Data(data) = chunk.content_mut()
            && let Some(flags) = data.first()
        {
            let mut patched = data.to_vec();
            patched[0] = flags & !VP8X_METADATA;
            *data = Bytes::from(patched);
        }
    }
    Ok(webp.encoder().bytes().to_vec())
}

/// Rewrites a GIF frame by frame without decompressing it: screen, palettes, frames, delays,
/// disposal, transparency and the loop count are kept; comments, XMP and every other
/// extension go. Returns the bytes and whether it has more than one frame.
fn rewrite_gif(bytes: &[u8]) -> Result<(Vec<u8>, bool), E2eError> {
    let mut options = gif::DecodeOptions::new();
    options.skip_frame_decoding(true);
    options.check_frame_consistency(true);
    options.set_memory_limit(gif::MemoryLimit::Bytes(
        std::num::NonZeroU64::new(MAX_DECODED_BYTES).ok_or(E2eError::Malformed)?,
    ));
    let mut decoder = options
        .read_info(Cursor::new(bytes))
        .map_err(|_| E2eError::Malformed)?;
    let (width, height) = (decoder.width(), decoder.height());
    if u32::from(width) > MAX_SIDE || u32::from(height) > MAX_SIDE {
        return Err(E2eError::ImageTooLarge);
    }
    let palette = decoder.global_palette().unwrap_or_default().to_vec();
    let mut encoder: Option<gif::Encoder<Vec<u8>>> = None;
    let mut frames = 0usize;
    while let Some(frame) = decoder.read_next_frame().map_err(|_| E2eError::Malformed)? {
        let frame = frame.clone();
        // The loop count is known once the first frame is reached.
        let writer = match encoder.as_mut() {
            Some(writer) => writer,
            None => {
                let mut writer = gif::Encoder::new(Vec::new(), width, height, &palette)
                    .map_err(|_| E2eError::Malformed)?;
                writer
                    .set_repeat(decoder.repeat())
                    .map_err(|_| E2eError::Malformed)?;
                encoder.insert(writer)
            }
        };
        writer
            .write_lzw_pre_encoded_frame(&frame)
            .map_err(|_| E2eError::Malformed)?;
        frames += 1;
    }
    let encoder = encoder.ok_or(E2eError::Malformed)?;
    let bytes = encoder.into_inner().map_err(|_| E2eError::Malformed)?;
    Ok((bytes, frames > 1))
}

/// Walks the frame headers of a GIF, without decoding pixels, and stops at the first limit
/// passed.
fn inspect_gif(bytes: &[u8]) -> Preview {
    let mut options = gif::DecodeOptions::new();
    options.skip_frame_decoding(true);
    options.check_frame_consistency(true);
    let Ok(mut decoder) = options.read_info(Cursor::new(bytes)) else {
        return Preview::None;
    };
    let (width, height) = (u32::from(decoder.width()), u32::from(decoder.height()));
    if !within_limits(width, height, 1) {
        return Preview::ThumbnailOnly;
    }
    let mut frames: u64 = 0;
    loop {
        match decoder.next_frame_info() {
            Ok(Some(_)) => {
                frames += 1;
                if frames > MAX_FRAMES as u64 || !within_limits(width, height, frames) {
                    return Preview::ThumbnailOnly;
                }
            }
            Ok(None) => break,
            Err(_) if frames > 0 => return Preview::ThumbnailOnly,
            Err(_) => return Preview::None,
        }
    }
    match frames {
        0 => Preview::None,
        1 => Preview::Still {
            mime: GIF,
            width,
            height,
        },
        _ => Preview::Animated { width, height },
    }
}
