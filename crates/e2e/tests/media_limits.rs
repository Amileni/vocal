//! Allocations while reading hostile images (T3.8, `decoding_limits_hold`). One test alone in
//! this process, so the allocator's peak belongs to it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::alloc::System;
use std::borrow::Cow;

use cap::Cap;
use img_parts::{Bytes, png::PngChunk};
use vocal_e2e::media::{self, Preview};

#[global_allocator]
static ALLOCATOR: Cap<System> = Cap::new(System, usize::MAX);

const MIB: usize = 1024 * 1024;

/// Runs `f`, then returns the peak memory of the whole process so far: this test is alone in
/// its process and its fixtures are small, so a decoded image would show.
fn peak<T>(f: impl FnOnce() -> T) -> (T, usize) {
    let value = f();
    (value, ALLOCATOR.max_allocated())
}

/// A PNG that only has a header: 10000 × 10000 RGBA pixels, 400 MB decoded.
fn huge_png_header() -> Vec<u8> {
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&10_000u32.to_be_bytes());
    ihdr.extend_from_slice(&10_000u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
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

/// 6000 frames of 2 × 2 pixels.
fn many_frames() -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = gif::Encoder::new(&mut out, 2, 2, &[0, 0, 0, 255, 255, 255]).unwrap();
        for _ in 0..6000 {
            let frame = gif::Frame {
                width: 2,
                height: 2,
                buffer: Cow::Owned(vec![0, 1, 1, 0]),
                ..gif::Frame::default()
            };
            encoder.write_frame(&frame).unwrap();
        }
    }
    out
}

#[test]
fn decoding_limits_hold() {
    let png = huge_png_header();
    let (preview, used) = peak(|| media::inspect(&png));
    assert_eq!(preview, Preview::ThumbnailOnly);
    assert!(used < 8 * MIB, "{used}");
    let (prepared, used) = peak(|| media::prepare(png.clone()).unwrap());
    assert!(prepared.thumbnail.is_none());
    assert!(used < 8 * MIB, "{used}");

    let gif = many_frames();
    let (preview, used) = peak(|| media::inspect(&gif));
    assert_eq!(preview, Preview::ThumbnailOnly);
    assert!(used < 8 * MIB, "{used}");
}
