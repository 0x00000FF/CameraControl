//! Raw NV12 wrapped in Matroska for ffmpeg's stdin.
//!
//! Plain rawvideo has no timestamps, so ffmpeg would assume a constant rate
//! and recordings would drift from the clock whenever the camera slows down
//! or a frame is lost.

/// Timestamps passed to `frame_header` count these.
pub const TICKS_PER_SECOND: i64 = 10_000;

fn element(id: &[u8], body: &[u8]) -> Vec<u8> {
    let mut v = id.to_vec();
    v.extend(size(body.len() as u64));
    v.extend(body);
    v
}
fn uint(id: &[u8], value: u64) -> Vec<u8> {
    element(id, &value.to_be_bytes())
}
/// Always the 8-byte form.
fn size(n: u64) -> [u8; 8] {
    (n | 1 << 56).to_be_bytes()
}

pub fn stream_header(width: u32, height: u32, fps: f32) -> Vec<u8> {
    let ebml = [
        element(&[0x42, 0x82], b"matroska"),
        uint(&[0x42, 0x87], 4),
        uint(&[0x42, 0x85], 2),
    ]
    .concat();
    let info = uint(
        &[0x2a, 0xd7, 0xb1],
        (1_000_000_000 / TICKS_PER_SECOND) as u64,
    );
    let video = [
        uint(&[0xb0], width as u64),
        uint(&[0xba], height as u64),
        element(&[0x2e, 0xb5, 0x24], b"NV12"),
    ]
    .concat();
    let track = [
        uint(&[0xd7], 1),
        uint(&[0x73, 0xc5], 1),
        uint(&[0x83], 1),
        uint(&[0x9c], 0),
        element(&[0x86], b"V_UNCOMPRESSED"),
        uint(&[0x23, 0xe3, 0x83], (1e9 / fps as f64) as u64),
        element(&[0xe0], &video),
    ]
    .concat();
    let mut out = element(&[0x1a, 0x45, 0xdf, 0xa3], &ebml);
    out.extend([
        0x18, 0x53, 0x80, 0x67, 0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    ]); // Segment, unknown size
    out.extend(element(&[0x15, 0x49, 0xa9, 0x66], &info));
    out.extend(element(
        &[0x16, 0x54, 0xae, 0x6b],
        &element(&[0xae], &track),
    ));
    out
}

/// Precedes `len` bytes of picture: one cluster holding one SimpleBlock.
pub fn frame_header(ticks: i64, len: usize) -> Vec<u8> {
    let time = uint(&[0xe7], ticks.max(0) as u64);
    let block = [0x81, 0, 0, 0x80]; // track 1, relative time 0, keyframe
    let mut out = vec![0x1f, 0x43, 0xb6, 0x75];
    out.extend(size((time.len() + 9 + block.len() + len) as u64));
    out.extend(time);
    out.push(0xa3);
    out.extend(size((block.len() + len) as u64));
    out.extend(block);
    out
}
