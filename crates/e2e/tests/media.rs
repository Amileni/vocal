//! Attachment images: metadata removal, thumbnails, animated GIFs and decoding limits (T3.8).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::borrow::Cow;
use std::io::Cursor;

use image::{ImageEncoder, RgbImage, RgbaImage};
use img_parts::{Bytes, ImageEXIF, jpeg::Jpeg, png::PngChunk};
use vocal_e2e::E2eError;
use vocal_e2e::media::{self, Crop, Preview};

// ---------------------------------------------------------------- fixtures

fn gradient(width: u32, height: u32) -> RgbImage {
    RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([(x * 255 / width) as u8, (y * 255 / height) as u8, 128])
    })
}

fn noise(width: u32, height: u32) -> RgbaImage {
    let mut state = 0x1234_5678u32;
    RgbaImage::from_fn(width, height, |_, _| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let [a, b, c, _] = state.to_le_bytes();
        image::Rgba([a, b, c, 255])
    })
}

fn jpeg(image: &RgbImage) -> Vec<u8> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
    out
}

fn png_rgb(image: &RgbImage) -> Vec<u8> {
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
    out
}

fn png_rgba(image: &RgbaImage) -> Vec<u8> {
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
    out
}

/// EXIF (big-endian TIFF) with an orientation and a GPS block holding a latitude.
fn exif_with_gps(orientation: u16) -> Vec<u8> {
    let mut t = Vec::new();
    t.extend_from_slice(b"MM\0*");
    t.extend_from_slice(&8u32.to_be_bytes());
    // IFD0: orientation, GPS pointer.
    t.extend_from_slice(&2u16.to_be_bytes());
    t.extend_from_slice(&0x0112u16.to_be_bytes());
    t.extend_from_slice(&3u16.to_be_bytes());
    t.extend_from_slice(&1u32.to_be_bytes());
    t.extend_from_slice(&orientation.to_be_bytes());
    t.extend_from_slice(&[0, 0]);
    t.extend_from_slice(&0x8825u16.to_be_bytes());
    t.extend_from_slice(&4u16.to_be_bytes());
    t.extend_from_slice(&1u32.to_be_bytes());
    t.extend_from_slice(&38u32.to_be_bytes());
    t.extend_from_slice(&0u32.to_be_bytes());
    // GPS IFD at 38: latitude reference "N", then the secret coordinates as ASCII.
    t.extend_from_slice(&2u16.to_be_bytes());
    t.extend_from_slice(&0x0001u16.to_be_bytes());
    t.extend_from_slice(&2u16.to_be_bytes());
    t.extend_from_slice(&2u32.to_be_bytes());
    t.extend_from_slice(b"N\0\0\0");
    t.extend_from_slice(&0x0002u16.to_be_bytes());
    t.extend_from_slice(&2u16.to_be_bytes());
    t.extend_from_slice(&12u32.to_be_bytes());
    t.extend_from_slice(&68u32.to_be_bytes());
    t.extend_from_slice(&0u32.to_be_bytes());
    assert_eq!(t.len(), 68);
    t.extend_from_slice(b"GPS-SECRET\0\0");
    t
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn decode(bytes: &[u8]) -> image::DynamicImage {
    image::load_from_memory(bytes).unwrap()
}

// ---------------------------------------------------------------- JPEG, PNG, WebP

#[test]
fn jpeg_exif_is_removed() {
    let original = jpeg(&gradient(64, 48));
    let mut parsed = Jpeg::from_bytes(Bytes::from(original)).unwrap();
    parsed.set_exif(Some(Bytes::from(exif_with_gps(6))));
    // XMP, a comment and a second picture after the end of the image (as in MPF files).
    let xmp = [
        b"http://ns.adobe.com/xap/1.0/\0".as_slice(),
        b"<x>XMP-SECRET</x>",
    ]
    .concat();
    parsed.segments_mut().insert(
        1,
        img_parts::jpeg::JpegSegment::new_with_contents(0xE1, Bytes::from(xmp)),
    );
    parsed.segments_mut().insert(
        1,
        img_parts::jpeg::JpegSegment::new_with_contents(0xFE, Bytes::from_static(b"COM-SECRET")),
    );
    let mut with_metadata = parsed.encoder().bytes().to_vec();
    with_metadata.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xFE, 0x00, 0x0E]);
    with_metadata.extend_from_slice(b"MPF-SECRET\0\0");
    with_metadata.extend_from_slice(&[0xFF, 0xD9]);
    assert!(contains(&with_metadata, b"GPS-SECRET"));

    let prepared = media::prepare(with_metadata.clone()).unwrap();

    assert_eq!(prepared.mime, "image/jpeg");
    for secret in [
        b"GPS-SECRET".as_slice(),
        b"XMP-SECRET",
        b"COM-SECRET",
        b"MPF-SECRET",
    ] {
        assert!(!contains(&prepared.bytes, secret));
    }
    // Only the orientation is left, so the photo still shows upright.
    let kept = Jpeg::from_bytes(Bytes::from(prepared.bytes.clone())).unwrap();
    let exif = kept.exif().unwrap();
    assert_eq!(exif.len(), 26);
    assert!(!contains(&exif, &0x8825u16.to_be_bytes()));
    assert!(prepared.bytes.ends_with(&[0xFF, 0xD9]));
    // The pixels are unchanged: no re-encoding.
    assert_eq!(decode(&prepared.bytes), decode(&with_metadata));
    assert_eq!((prepared.width, prepared.height), (64, 48));
    // Orientation 6 turns the picture a quarter: the thumbnail is upright.
    let thumbnail = prepared.thumbnail.unwrap();
    assert_eq!((thumbnail.width, thumbnail.height), (48, 64));
}

#[test]
fn jpeg_metadata_between_scans_is_removed() {
    // Segments after the first scan, as progressive encoders and editors may write them.
    let mut bytes = jpeg(&gradient(32, 32));
    let original = bytes.clone();
    let end = bytes.len() - 2;
    assert_eq!(&bytes[end..], &[0xFF, 0xD9]);
    let mut between = Vec::new();
    between.extend_from_slice(&[0xFF, 0xFE, 0x00, 0x0E]);
    between.extend_from_slice(b"SCAN-SECRET\0");
    let xmp = [b"http://ns.adobe.com/xap/1.0/\0".as_slice(), b"XMP2-SECRET"].concat();
    between.extend_from_slice(&[0xFF, 0xE1]);
    between.extend_from_slice(&u16::try_from(xmp.len() + 2).unwrap().to_be_bytes());
    between.extend_from_slice(&xmp);
    // A restart interval, which decoding needs: kept.
    between.extend_from_slice(&[0xFF, 0xDD, 0x00, 0x04, 0x00, 0x00]);
    bytes.splice(end..end, between);

    let prepared = media::prepare(bytes).unwrap();

    assert!(!contains(&prepared.bytes, b"SCAN-SECRET"));
    assert!(!contains(&prepared.bytes, b"XMP2-SECRET"));
    assert!(contains(&prepared.bytes, &[0xFF, 0xDD, 0x00, 0x04]));
    assert_eq!(decode(&prepared.bytes), decode(&original));
}

#[test]
fn animated_webp_and_png_show_their_thumbnail_only() {
    // Only GIFs are shown animated (decision D15).
    let image = gradient(16, 16);
    let mut webp = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut webp)
        .encode(image.as_raw(), 16, 16, image::ExtendedColorType::Rgb8)
        .unwrap();
    assert!(media::is_valid_thumbnail(&webp));
    let mut animated = img_parts::webp::WebP::from_bytes(Bytes::from(webp)).unwrap();
    animated.chunks_mut().insert(
        0,
        img_parts::riff::RiffChunk::new(
            *b"ANIM",
            img_parts::riff::RiffContent::Data(Bytes::from_static(&[0, 0, 0, 0, 0, 0])),
        ),
    );
    let animated = animated.encoder().bytes().to_vec();
    assert_eq!(media::inspect(&animated), Preview::ThumbnailOnly);
    assert!(!media::is_valid_thumbnail(&animated));

    let mut apng = img_parts::png::Png::from_bytes(Bytes::from(png_rgb(&image))).unwrap();
    apng.chunks_mut().insert(
        1,
        PngChunk::new(*b"acTL", Bytes::from_static(&[0, 0, 0, 2, 0, 0, 0, 0])),
    );
    let apng = apng.encoder().bytes().to_vec();
    assert_eq!(media::inspect(&apng), Preview::ThumbnailOnly);
}

#[test]
fn png_and_webp_metadata_is_removed() {
    let image = gradient(40, 30);
    let mut png = img_parts::png::Png::from_bytes(Bytes::from(png_rgb(&image))).unwrap();
    png.chunks_mut().insert(
        1,
        PngChunk::new(*b"tEXt", Bytes::from_static(b"Comment\0PNG-SECRET")),
    );
    png.set_exif(Some(Bytes::from(exif_with_gps(1))));
    let png = png.encoder().bytes().to_vec();
    let prepared = media::prepare(png.clone()).unwrap();
    assert!(!contains(&prepared.bytes, b"PNG-SECRET"));
    assert!(!contains(&prepared.bytes, b"GPS-SECRET"));
    // Orientation 1 is the default: no EXIF at all.
    assert!(!contains(&prepared.bytes, b"eXIf"));
    assert_eq!(decode(&prepared.bytes), decode(&png));

    let mut webp = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut webp)
        .encode(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
    let mut webp = img_parts::webp::WebP::from_bytes(Bytes::from(webp)).unwrap();
    webp.set_exif(Some(Bytes::from(exif_with_gps(1))));
    webp.chunks_mut().push(img_parts::riff::RiffChunk::new(
        *b"XMP ",
        img_parts::riff::RiffContent::Data(Bytes::from_static(b"WEBP-SECRET")),
    ));
    let webp = webp.encoder().bytes().to_vec();
    assert!(contains(&webp, b"GPS-SECRET"));
    let prepared = media::prepare(webp.clone()).unwrap();
    assert_eq!(prepared.mime, "image/webp");
    assert!(!contains(&prepared.bytes, b"GPS-SECRET"));
    assert!(!contains(&prepared.bytes, b"WEBP-SECRET"));
    assert_eq!(decode(&prepared.bytes), decode(&webp));
}

#[test]
fn thumbnail_is_webp_800px() {
    let prepared = media::prepare(png_rgb(&gradient(2000, 1000))).unwrap();
    assert_eq!((prepared.width, prepared.height), (2000, 1000));
    let thumbnail = prepared.thumbnail.unwrap();
    assert_eq!(media::detect_mime(&thumbnail.webp), "image/webp");
    assert_eq!((thumbnail.width, thumbnail.height), (800, 400));
    assert!(media::is_valid_thumbnail(&thumbnail.webp));
    let decoded = decode(&thumbnail.webp);
    assert_eq!((decoded.width(), decoded.height()), (800, 400));

    // Too heavy at 800 px (decision D8): made again at 400 px.
    let prepared = media::prepare(png_rgba(&noise(1600, 1200))).unwrap();
    let thumbnail = prepared.thumbnail.unwrap();
    assert_eq!((thumbnail.width, thumbnail.height), (400, 300));

    // Small images keep their size.
    let prepared = media::prepare(png_rgb(&gradient(30, 20))).unwrap();
    let thumbnail = prepared.thumbnail.unwrap();
    assert_eq!((thumbnail.width, thumbnail.height), (30, 20));
}

// ---------------------------------------------------------------- GIF

/// A GIF of `frames` frames of `w`×`h` on a `screen_w`×`screen_h` screen, with a comment and
/// an XMP extension.
fn gif(screen: (u16, u16), size: (u16, u16), frames: usize, repeat: gif::Repeat) -> Vec<u8> {
    let palette = [0u8, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255];
    let mut out = Vec::new();
    {
        let mut encoder = gif::Encoder::new(&mut out, screen.0, screen.1, &palette).unwrap();
        encoder.set_repeat(repeat).unwrap();
        encoder
            .write_raw_extension(gif::Extension::Comment.into(), &[b"GIF-COMMENT-SECRET"])
            .unwrap();
        encoder
            .write_raw_extension(
                gif::Extension::Application.into(),
                &[b"XMP DataXMP", b"GIF-XMP-SECRET"],
            )
            .unwrap();
        for i in 0..frames {
            let pixels: Vec<u8> = (0..usize::from(size.0) * usize::from(size.1))
                .map(|p| ((p + i) % 4) as u8)
                .collect();
            let mut frame = gif::Frame {
                width: size.0,
                height: size.1,
                delay: 10 * (i as u16 % 5 + 1),
                buffer: Cow::Owned(pixels),
                ..gif::Frame::default()
            };
            frame.transparent = Some(3);
            encoder.write_frame(&frame).unwrap();
        }
    }
    out
}

/// Every frame as RGBA, with its delay; and the loop count.
fn gif_frames(bytes: &[u8]) -> (Vec<(u16, Vec<u8>)>, gif::Repeat) {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut decoder = options.read_info(Cursor::new(bytes)).unwrap();
    let mut frames = Vec::new();
    while let Some(frame) = decoder.read_next_frame().unwrap() {
        frames.push((frame.delay, frame.buffer.to_vec()));
    }
    (frames, decoder.repeat())
}

#[test]
fn gif_stays_animated() {
    let original = gif((20, 10), (20, 10), 3, gif::Repeat::Finite(3));
    assert!(contains(&original, b"GIF-COMMENT-SECRET"));

    let prepared = media::prepare(original.clone()).unwrap();

    assert_eq!(prepared.mime, "image/gif");
    assert!(prepared.animated);
    assert!(!contains(&prepared.bytes, b"GIF-COMMENT-SECRET"));
    assert!(!contains(&prepared.bytes, b"GIF-XMP-SECRET"));
    // Frames, delays, pixels and loop count are unchanged.
    assert_eq!(gif_frames(&prepared.bytes), gif_frames(&original));
    assert_eq!(gif_frames(&prepared.bytes).1, gif::Repeat::Finite(3));
    // The thumbnail is the first frame.
    let thumbnail = prepared.thumbnail.unwrap();
    assert_eq!((thumbnail.width, thumbnail.height), (20, 10));
    assert_eq!(
        decode(&thumbnail.webp).to_rgba8().into_raw(),
        decode(&original).to_rgba8().into_raw()
    );
    assert_eq!(
        media::inspect(&prepared.bytes),
        Preview::Animated {
            width: 20,
            height: 10
        }
    );

    // One frame: not animated.
    let still = media::prepare(gif((4, 4), (4, 4), 1, gif::Repeat::Infinite)).unwrap();
    assert!(!still.animated);
}

#[test]
fn gif_limits_hold() {
    // Thousands of tiny frames: past the frame limit, only the thumbnail is shown.
    let many = gif((2, 2), (2, 2), 6000, gif::Repeat::Infinite);
    assert_eq!(media::inspect(&many), Preview::ThumbnailOnly);
    // A large screen and tiny frames: frames × width × height × 4 passes 256 MiB.
    let heavy = gif((1000, 1000), (1, 1), 70, gif::Repeat::Infinite);
    assert_eq!(media::inspect(&heavy), Preview::ThumbnailOnly);
    let fine = gif((1000, 1000), (1, 1), 60, gif::Repeat::Infinite);
    assert_eq!(
        media::inspect(&fine),
        Preview::Animated {
            width: 1000,
            height: 1000
        }
    );
    // Too wide a screen.
    let wide = gif((9000, 1), (1, 1), 2, gif::Repeat::Infinite);
    assert_eq!(media::inspect(&wide), Preview::ThumbnailOnly);
    assert!(matches!(media::prepare(wide), Err(E2eError::ImageTooLarge)));
}

// ---------------------------------------------------------------- limits and types

/// A PNG that only has a header: 10000 × 10000 pixels.
fn huge_png_header() -> Vec<u8> {
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&10_000u32.to_be_bytes());
    ihdr.extend_from_slice(&10_000u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8 bits, RGBA
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    for chunk in [
        PngChunk::new(*b"IHDR", Bytes::from(ihdr)),
        PngChunk::new(*b"IDAT", Bytes::from_static(&[0x78, 0x9c, 0x03, 0x00])),
        PngChunk::new(*b"IEND", Bytes::new()),
    ] {
        png.extend_from_slice(&chunk.encoder().bytes());
    }
    png
}

#[test]
fn decoding_limits_hold() {
    // Allocations are measured in tests/media_limits.rs, alone in its process.
    let png = huge_png_header();
    assert_eq!(media::detect_mime(&png), "image/png");
    assert_eq!(media::inspect(&png), Preview::ThumbnailOnly);
    let prepared = media::prepare(png.clone()).unwrap();
    assert!(prepared.thumbnail.is_none());
    assert!(!media::is_valid_thumbnail(&png));
}

#[test]
fn svg_and_html_are_never_previewable() {
    let svg = br#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#;
    let html = b"<!DOCTYPE html><html><body><script>alert(1)</script></body></html>";
    for bytes in [svg.as_slice(), html.as_slice(), b"just text"] {
        assert!(!media::is_previewable(media::detect_mime(bytes)));
        assert_eq!(media::inspect(bytes), Preview::None);
        let prepared = media::prepare(bytes.to_vec()).unwrap();
        assert_eq!(prepared.bytes, bytes);
        assert!(prepared.thumbnail.is_none());
        assert!(!prepared.animated);
    }
    // The type comes from the bytes, never from a name or a claimed type.
    let jpeg = jpeg(&gradient(8, 8));
    assert_eq!(
        media::inspect(&jpeg),
        Preview::Still {
            mime: "image/jpeg",
            width: 8,
            height: 8
        }
    );
    // A thumbnail must be a small WebP.
    assert!(!media::is_valid_thumbnail(&jpeg));
}

#[test]
fn broken_images_are_refused_rather_than_sent_with_metadata() {
    let mut truncated = jpeg(&gradient(16, 16));
    truncated.truncate(40);
    assert!(matches!(
        media::prepare(truncated),
        Err(E2eError::Malformed)
    ));
}

// ---------------------------------------------------------------- profile pictures (T3.5.2)

const AVATAR: u32 = media::AVATAR_SIDE;

fn crop(x: u32, y: u32, side: u32) -> Crop {
    Crop { x, y, side }
}

/// The pixel in the middle of a picture.
fn middle(bytes: &[u8]) -> [u8; 3] {
    let image = decode(bytes).to_rgb8();
    image.get_pixel(image.width() / 2, image.height() / 2).0
}

fn close(pixel: [u8; 3], expected: [u8; 3]) -> bool {
    pixel
        .iter()
        .zip(expected)
        .all(|(&a, b)| a.abs_diff(b) <= 12)
}

/// Four quarters: red, green, blue and white, from the top left to the bottom right.
fn quarters(side: u32) -> RgbImage {
    RgbImage::from_fn(side, side, |x, y| {
        image::Rgb(match (x < side / 2, y < side / 2) {
            (true, true) => [255, 0, 0],
            (false, true) => [0, 255, 0],
            (true, false) => [0, 0, 255],
            (false, false) => [255, 255, 255],
        })
    })
}

#[test]
fn avatar_is_cropped_resized_and_clean() {
    // The second quarter of a photo that says where it was taken.
    let mut photo = Jpeg::from_bytes(Bytes::from(jpeg(&quarters(600)))).unwrap();
    photo.set_exif(Some(Bytes::from(exif_with_gps(1))));
    let photo = photo.encoder().bytes().to_vec();
    let avatar = media::prepare_avatar(&photo, crop(320, 20, 260)).unwrap();
    assert_eq!(media::detect_mime(&avatar), "image/jpeg");
    let image = decode(&avatar);
    assert_eq!((image.width(), image.height()), (AVATAR, AVATAR));
    assert!(close(middle(&avatar), [0, 255, 0]));
    assert!(!contains(&avatar, b"GPS-SECRET"));
    assert!(!contains(&avatar, b"Exif"));
    assert!(media::is_valid_avatar(&avatar));

    // What is transparent shows a light grey.
    let clear = png_rgba(&RgbaImage::from_pixel(
        300,
        300,
        image::Rgba([255, 0, 0, 0]),
    ));
    let avatar = media::prepare_avatar(&clear, crop(0, 0, 300)).unwrap();
    assert!(close(middle(&avatar), media::AVATAR_BACKGROUND));

    // Noise does not compress: the quality goes down until it fits.
    let avatar = media::prepare_avatar(&png_rgba(&noise(256, 256)), crop(0, 0, 256)).unwrap();
    assert!(avatar.len() <= media::MAX_AVATAR_BYTES, "{}", avatar.len());
    assert!(media::is_valid_avatar(&avatar));

    // A small picture is enlarged.
    let avatar = media::prepare_avatar(&png_rgb(&gradient(40, 30)), crop(0, 0, 30)).unwrap();
    assert!(media::is_valid_avatar(&avatar));
}

#[test]
fn crop_follows_the_orientation() {
    // Orientation 6: the file is shown turned a quarter clockwise, so its bottom left corner
    // (blue) is at the top left of what the person sees, and its top left (red) at the top
    // right.
    let mut photo = Jpeg::from_bytes(Bytes::from(jpeg(&quarters(400)))).unwrap();
    photo.set_exif(Some(Bytes::from(exif_with_gps(6))));
    let photo = photo.encoder().bytes().to_vec();
    let top_left = media::prepare_avatar(&photo, crop(10, 10, 180)).unwrap();
    assert!(close(middle(&top_left), [0, 0, 255]));
    let top_right = media::prepare_avatar(&photo, crop(210, 10, 180)).unwrap();
    assert!(close(middle(&top_right), [255, 0, 0]));
}

#[test]
fn crop_outside_the_picture_is_refused() {
    let picture = png_rgb(&gradient(300, 200));
    for outside in [
        crop(0, 0, 0),
        crop(0, 0, 201),
        crop(101, 0, 200),
        crop(300, 0, 1),
        crop(u32::MAX, 0, 2),
        crop(0, 1, u32::MAX),
    ] {
        assert!(
            matches!(
                media::prepare_avatar(&picture, outside),
                Err(E2eError::BadCrop)
            ),
            "{outside:?}"
        );
    }
    media::prepare_avatar(&picture, crop(100, 0, 200)).unwrap();
    // Not a picture.
    assert!(matches!(
        media::prepare_avatar(b"<svg xmlns='http://www.w3.org/2000/svg'/>", crop(0, 0, 1)),
        Err(E2eError::Malformed)
    ));
}

#[test]
fn avatar_size_is_read_from_the_header() {
    let right = jpeg(&gradient(AVATAR, AVATAR));
    assert!(media::is_valid_avatar(&right));
    assert!(!media::is_valid_avatar(&jpeg(&gradient(AVATAR, 255))));
    assert!(!media::is_valid_avatar(&jpeg(&gradient(512, 512))));
    // Another type.
    assert!(!media::is_valid_avatar(&png_rgb(&gradient(AVATAR, AVATAR))));
    assert!(!media::is_valid_avatar(b""));
    // Padded after the end of the picture.
    let mut heavy = right.clone();
    heavy.resize(media::MAX_AVATAR_BYTES + 1, 0);
    assert!(!media::is_valid_avatar(&heavy));
    // A header that claims 60000 × 60000: refused without its pixels.
    let mut huge = right;
    let frame = huge.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
    huge[frame + 5..frame + 9].copy_from_slice(&[0xEA, 0x60, 0xEA, 0x60]);
    assert!(!media::is_valid_avatar(&huge));
}
