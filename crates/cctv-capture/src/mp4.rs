//! Just enough MP4: split ffmpeg's fragmented stream into init and fragments,
//! and turn a fragmented recording into a normal, seekable file in place.
use anyhow::{Context, Result, bail, ensure};
use bytes::{Bytes, BytesMut};
use std::ops::Range;

/// Largest box accepted from a stream; anything bigger means lost sync.
const MAX_BOX: usize = 64 << 20;

pub fn u32_at(b: &[u8], at: usize) -> Result<u32> {
    let s = b.get(at..at + 4).context("short MP4 box")?;
    Ok(u32::from_be_bytes(s.try_into()?))
}
pub fn u64_at(b: &[u8], at: usize) -> Result<u64> {
    let s = b.get(at..at + 8).context("short MP4 box")?;
    Ok(u64::from_be_bytes(s.try_into()?))
}

/// Type, total size and header length. `None` if more bytes are needed.
pub fn box_header(b: &[u8]) -> Result<Option<([u8; 4], u64, usize)>> {
    if b.len() < 8 {
        return Ok(None);
    }
    let kind = b[4..8].try_into()?;
    let (size, header) = match u32_at(b, 0)? {
        1 if b.len() < 16 => return Ok(None),
        1 => (u64_at(b, 8)?, 16),
        n => (n as u64, 8),
    };
    ensure!(size >= header as u64, "bad MP4 box size {size}");
    Ok(Some((kind, size, header)))
}

/// Type, whole range, body start.
type Child = ([u8; 4], Range<usize>, usize);

/// Child boxes, as positions within `b`.
fn children(b: &[u8], mut at: usize) -> Result<Vec<Child>> {
    let mut out = vec![];
    while at < b.len() {
        let (kind, size, header) = box_header(&b[at..])?.context("short MP4 box")?;
        let end = at
            .checked_add(size as usize)
            .filter(|&e| e <= b.len())
            .context("MP4 box overruns its parent")?;
        out.push((kind, at..end, at + header));
        at = end;
    }
    Ok(out)
}

/// First box at `path` below the box `b`, header included.
fn find<'a>(b: &'a [u8], path: &[&[u8; 4]]) -> Result<&'a [u8]> {
    let Some((first, rest)) = path.split_first() else {
        return Ok(b);
    };
    let range = children(b, 8)?
        .into_iter()
        .find(|(kind, ..)| kind == *first)
        .map(|(_, r, _)| r)
        .with_context(|| format!("no {} box", String::from_utf8_lossy(*first)))?;
    find(&b[range], rest)
}

/// Splits a byte stream into top-level boxes.
#[derive(Default)]
pub struct Splitter {
    buf: BytesMut,
}
impl Splitter {
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }
    pub fn next_box(&mut self) -> Result<Option<([u8; 4], Bytes)>> {
        let Some((kind, size, _)) = box_header(&self.buf)? else {
            return Ok(None);
        };
        ensure!(
            size as usize <= MAX_BOX,
            "implausible MP4 box of {size} bytes"
        );
        if self.buf.len() < size as usize {
            return Ok(None);
        }
        Ok(Some((kind, self.buf.split_to(size as usize).freeze())))
    }
}

/// What a `moov` says about its single video track.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Track {
    pub timescale: u32,
    default_duration: u32,
    default_size: u32,
    default_flags: u32,
}

/// What a viewer or a recording needs before the first fragment.
pub struct Init {
    pub ftyp: Bytes,
    pub moov: Bytes,
    pub track: Track,
}

pub fn parse_moov(moov: &[u8]) -> Result<Track> {
    let mdhd = find(moov, &[b"trak", b"mdia", b"mdhd"])?;
    let timescale = u32_at(mdhd, if mdhd.get(8) == Some(&1) { 28 } else { 20 })?;
    ensure!(timescale > 0, "zero timescale");
    let trex = find(moov, &[b"mvex", b"trex"])?;
    Ok(Track {
        timescale,
        default_duration: u32_at(trex, 20)?,
        default_size: u32_at(trex, 24)?,
        default_flags: u32_at(trex, 28)?,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    /// From the start of the `moof` in a fragment; from the start of the file
    /// in a recording.
    pub offset: u64,
    pub size: u32,
    pub duration: u32,
    pub keyframe: bool,
}

#[derive(Debug, PartialEq)]
pub struct Moof {
    pub decode_time: u64,
    pub samples: Vec<Sample>,
}

pub fn parse_moof(moof: &[u8], track: &Track) -> Result<Moof> {
    let traf = find(moof, &[b"traf"])?;
    let mut t = *track;
    let mut decode_time = None;
    let mut samples = vec![];
    for (kind, range, body) in children(traf, 8)? {
        let b = &traf[..range.end];
        let flags = u32_at(b, body)? & 0xff_ffff;
        match &kind {
            b"tfhd" => {
                ensure!(flags & 1 == 0, "fragment uses absolute offsets");
                let mut at = body + 8 + if flags & 2 != 0 { 4 } else { 0 };
                for (bit, field) in [
                    (8, &mut t.default_duration),
                    (0x10, &mut t.default_size),
                    (0x20, &mut t.default_flags),
                ] {
                    if flags & bit != 0 {
                        *field = u32_at(b, at)?;
                        at += 4;
                    }
                }
            }
            b"tfdt" => {
                decode_time = Some(if b[body] == 1 {
                    u64_at(b, body + 4)?
                } else {
                    u32_at(b, body + 4)? as u64
                });
            }
            b"trun" => {
                let count = u32_at(b, body + 4)?;
                let mut at = body + 8;
                let mut take = |on: bool, default: u32| -> Result<u32> {
                    if !on {
                        return Ok(default);
                    }
                    at += 4;
                    u32_at(b, at - 4)
                };
                ensure!(flags & 1 != 0, "fragment without data offset");
                let mut offset = take(true, 0)? as u64;
                let first_flags = take(flags & 4 != 0, t.default_flags)?;
                for i in 0..count {
                    let duration = take(flags & 0x100 != 0, t.default_duration)?;
                    let size = take(flags & 0x200 != 0, t.default_size)?;
                    let sample_flags = take(
                        flags & 0x400 != 0,
                        if i == 0 { first_flags } else { t.default_flags },
                    )?;
                    take(flags & 0x800 != 0, 0)?;
                    samples.push(Sample {
                        offset,
                        size,
                        duration,
                        keyframe: sample_flags & 0x1_0000 == 0,
                    });
                    offset += size as u64;
                }
            }
            _ => {}
        }
    }
    Ok(Moof {
        decode_time: decode_time.context("fragment without tfdt")?,
        samples,
    })
}

/// Moves a fragment's decode time, so that a recording starts at zero.
pub fn set_decode_time(moof: &mut [u8], time: u64) -> Result<()> {
    let traf = children(moof, 8)?
        .into_iter()
        .find(|(k, ..)| k == b"traf")
        .context("no traf box")?
        .1;
    let (_, _, body) = children(&moof[..traf.end], traf.start + 8)?
        .into_iter()
        .find(|(k, ..)| k == b"tfdt")
        .context("no tfdt box")?;
    if moof[body] == 1 {
        moof[body + 4..body + 12].copy_from_slice(&time.to_be_bytes());
    } else {
        moof[body + 4..body + 8].copy_from_slice(&u32::try_from(time)?.to_be_bytes());
    }
    Ok(())
}

/// Corrects the decoder configuration in `moov` from the first sample.
///
/// VAAPI drivers write their own parameter sets into the stream, and those can
/// differ from what ffmpeg predicted and put in the header. Decoders that
/// trust the header then show garbage (HEVC on radeonsi) or may do so. Also
/// renames `hev1` to `hvc1`, the only HEVC tag Apple players accept; ffmpeg is
/// asked for `hev1` because it removes the driver's sets under `hvc1`.
pub fn adopt_parameter_sets(moov: &[u8], sample: &[u8]) -> Result<Vec<u8>> {
    fn walk(b: &[u8], sample: &[u8]) -> Result<Vec<u8>> {
        let mut kind: [u8; 4] = b[4..8].try_into()?;
        let first_child = match &kind {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => 8,
            b"stsd" => 16,
            b"avc1" | b"hev1" | b"hvc1" | b"av01" => 86,
            b"avcC" => return Ok(boxed(&kind, &avc_config(&b[8..], sample)?)),
            b"hvcC" => return Ok(boxed(&kind, &hevc_config(&b[8..], sample)?)),
            b"av1C" => return Ok(boxed(&kind, &av1_config(&b[8..], sample)?)),
            _ => return Ok(b.to_vec()),
        };
        if &kind == b"hev1" {
            kind = *b"hvc1";
        }
        let mut body = b.get(8..first_child).context("short MP4 box")?.to_vec();
        for (_, range, _) in children(b, first_child)? {
            body.extend(walk(&b[range], sample)?);
        }
        Ok(boxed(&kind, &body))
    }
    walk(moov, sample)
}

/// NAL units of a sample with 4-byte lengths.
fn nal_units(mut sample: &[u8]) -> Result<Vec<&[u8]>> {
    let mut out = vec![];
    while !sample.is_empty() {
        let end = 4 + u32_at(sample, 0)? as usize;
        let nal = sample
            .get(4..end)
            .filter(|n| n.len() > 1)
            .context("bad NAL unit length")?;
        out.push(nal);
        sample = &sample[end..];
    }
    Ok(out)
}

fn with_length(nal: &[u8]) -> Vec<u8> {
    [&(nal.len() as u16).to_be_bytes(), nal].concat()
}

fn avc_config(old: &[u8], sample: &[u8]) -> Result<Vec<u8>> {
    let nals = nal_units(sample)?;
    let of = |kind| nals.iter().find(|n| n[0] & 31 == kind);
    let (Some(sps), Some(pps)) = (of(7), of(8)) else {
        return Ok(old.to_vec());
    };
    ensure!(
        sps.len() > 3 && old.len() > 6 && old[5] & 31 == 1,
        "unexpected avcC"
    );
    // Whatever follows the one SPS and one PPS: chroma format, bit depth.
    let length = |at: usize| -> Result<usize> {
        Ok(u16::from_be_bytes(old.get(at..at + 2).context("short avcC")?.try_into()?) as usize)
    };
    let pps_at = 8 + length(6)?;
    let tail = old
        .get(pps_at + 3 + length(pps_at + 1)?..)
        .context("short avcC")?;
    Ok([
        &[1, sps[1], sps[2], sps[3], old[4], 0xe1],
        &with_length(sps)[..],
        &[1],
        &with_length(pps),
        tail,
    ]
    .concat())
}

fn hevc_config(old: &[u8], sample: &[u8]) -> Result<Vec<u8>> {
    let nals = nal_units(sample)?;
    let of = |kind| nals.iter().find(|n| n[0] >> 1 & 63 == kind);
    let (Some(vps), Some(sps), Some(pps)) = (of(32), of(33), of(34)) else {
        return Ok(old.to_vec());
    };
    let mut out = old.get(..22).context("short hvcC")?.to_vec();
    // Profile, tier and level: twelve bytes after the SPS's first three, here
    // without the emulation prevention bytes.
    let mut plain = vec![];
    for &b in sps.iter() {
        if !(b == 3 && plain.ends_with(&[0, 0])) {
            plain.push(b);
        }
    }
    out[1..13].copy_from_slice(plain.get(3..15).context("short SPS")?);
    out.push(3);
    for (kind, nal) in [(32, vps), (33, sps), (34, pps)] {
        out.extend([0x80 | kind, 0, 1]);
        out.extend(with_length(nal));
    }
    Ok(out)
}

fn av1_config(old: &[u8], sample: &[u8]) -> Result<Vec<u8>> {
    let mut at = 0;
    while let Some(&header) = sample.get(at) {
        ensure!(header & 2 != 0, "AV1 unit without size");
        let mut start = at + 1 + (header as usize >> 2 & 1);
        let mut size = 0usize;
        for shift in (0..35).step_by(7) {
            let b = *sample.get(start).context("short AV1 unit")?;
            start += 1;
            size |= (b as usize & 127) << shift;
            if b & 128 == 0 {
                break;
            }
        }
        let end = start
            .checked_add(size)
            .filter(|&e| e <= sample.len())
            .context("AV1 unit overruns its sample")?;
        if header >> 3 & 15 == 1 {
            return Ok([old.get(..4).context("short av1C")?, &sample[at..end]].concat());
        }
        at = end;
    }
    Ok(old.to_vec())
}

// Recording layout. While open: ftyp, PLACEHOLDER, moov (init), moof, mdat, ...
// playable as fragmented MP4 up to the last whole fragment. On close a normal
// moov is appended and the placeholder is overwritten to become the header of
// one mdat spanning everything between itself and that moov.

pub const PLACEHOLDER: [u8; 16] = [0, 0, 0, 16, b'f', b'r', b'e', b'e', 0, 0, 0, 0, 0, 0, 0, 0];

pub fn mdat_header(size: u64) -> [u8; 16] {
    let mut h = [0, 0, 0, 1, b'm', b'd', b'a', b't', 0, 0, 0, 0, 0, 0, 0, 0];
    h[8..].copy_from_slice(&size.to_be_bytes());
    h
}

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    v.extend(kind);
    v.extend(body);
    v
}

/// A version-0 table box: entry count, then `entries`.
fn table(kind: &[u8; 4], width: usize, entries: &[u32]) -> Vec<u8> {
    let mut body = vec![0; 4];
    body.extend(((entries.len() / width) as u32).to_be_bytes());
    entries.iter().for_each(|e| body.extend(e.to_be_bytes()));
    boxed(kind, &body)
}

pub fn total_duration(samples: &[Sample]) -> u64 {
    samples.iter().map(|s| s.duration as u64).sum()
}

/// A complete `moov` for `samples`, derived from the fragmented one.
/// `created` is in Unix seconds.
pub fn build_moov(init: &[u8], samples: &[Sample], created: i64) -> Result<Vec<u8>> {
    let track = parse_moov(init)?;
    let media = total_duration(samples);
    let mvhd = find(init, &[b"mvhd"])?;
    let movie_scale = u32_at(mvhd, if mvhd.get(8) == Some(&1) { 28 } else { 20 })? as u64;
    let times = Times {
        created: (created + 2_082_844_800).max(0) as u64,
        movie: media * movie_scale / track.timescale as u64,
        media,
    };
    let stbl = sample_table(
        find(init, &[b"trak", b"mdia", b"minf", b"stbl", b"stsd"])?,
        samples,
    );
    rebuild(init, &times, &stbl)
}

struct Times {
    created: u64,
    movie: u64,
    media: u64,
}

fn rebuild(b: &[u8], times: &Times, stbl: &[u8]) -> Result<Vec<u8>> {
    let mut body = vec![];
    for (kind, range, _) in children(b, 8)? {
        let child = &b[range];
        match &kind {
            // Fragment defaults and the edit list no longer apply.
            b"mvex" | b"edts" => {}
            b"trak" | b"mdia" | b"minf" => body.extend(rebuild(child, times, stbl)?),
            b"stbl" => body.extend(stbl),
            b"mvhd" | b"mdhd" => body.extend(with_times(
                child,
                times.created,
                if &kind == b"mvhd" {
                    times.movie
                } else {
                    times.media
                },
                4,
            )?),
            b"tkhd" => body.extend(with_times(child, times.created, times.movie, 8)?),
            _ => body.extend(child),
        }
    }
    Ok(boxed(b[4..8].try_into()?, &body))
}

/// Sets creation, modification and duration; `gap` bytes lie between the
/// modification time and the duration in all three header boxes.
fn with_times(b: &[u8], created: u64, duration: u64, gap: usize) -> Result<Vec<u8>> {
    let mut b = b.to_vec();
    let wide = b.get(8) == Some(&1);
    let width = if wide { 8 } else { 4 };
    for (at, value) in [
        (12, created),
        (12 + width, created),
        (12 + 2 * width + gap, duration),
    ] {
        let slot = b.get_mut(at..at + width).context("short header box")?;
        if wide {
            slot.copy_from_slice(&value.to_be_bytes());
        } else {
            slot.copy_from_slice(&u32::try_from(value)?.to_be_bytes());
        }
    }
    Ok(b)
}

fn sample_table(stsd: &[u8], samples: &[Sample]) -> Vec<u8> {
    let mut stts: Vec<u32> = vec![];
    // One chunk per run of adjacent samples.
    let mut chunks: Vec<(u64, u32)> = vec![];
    let mut end = u64::MAX;
    for s in samples {
        match stts.last_chunk_mut::<2>() {
            Some([n, d]) if *d == s.duration => *n += 1,
            _ => stts.extend([1, s.duration]),
        }
        match chunks.last_mut() {
            Some((_, n)) if s.offset == end => *n += 1,
            _ => chunks.push((s.offset, 1)),
        }
        end = s.offset + s.size as u64;
    }
    let mut stsc: Vec<u32> = vec![];
    for (i, &(_, n)) in chunks.iter().enumerate() {
        if stsc.last_chunk::<3>().is_none_or(|l| l[1] != n) {
            stsc.extend([i as u32 + 1, n, 1]);
        }
    }
    let keys: Vec<u32> = samples
        .iter()
        .zip(1..)
        .filter(|(s, _)| s.keyframe)
        .map(|(_, n)| n)
        .collect();
    let co64: Vec<u32> = chunks
        .iter()
        .flat_map(|&(o, _)| [(o >> 32) as u32, o as u32])
        .collect();
    let mut stsz = vec![0; 8];
    stsz.extend((samples.len() as u32).to_be_bytes());
    samples
        .iter()
        .for_each(|s| stsz.extend(s.size.to_be_bytes()));
    boxed(
        b"stbl",
        &[
            stsd.to_vec(),
            table(b"stts", 2, &stts),
            table(b"stss", 1, &keys),
            table(b"stsc", 3, &stsc),
            boxed(b"stsz", &stsz),
            table(b"co64", 2, &co64),
        ]
        .concat(),
    )
}

/// Duration in seconds from a normal `moov`.
pub fn moov_duration(moov: &[u8]) -> Result<f64> {
    let mdhd = find(moov, &[b"trak", b"mdia", b"mdhd"])?;
    let (scale, duration) = match mdhd.get(8) {
        Some(1) => (u32_at(mdhd, 28)?, u64_at(mdhd, 32)?),
        Some(_) => (u32_at(mdhd, 20)?, u32_at(mdhd, 24)? as u64),
        None => bail!("short mdhd box"),
    };
    ensure!(scale > 0, "zero timescale");
    Ok(duration as f64 / scale as f64)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn full(kind: &[u8; 4], version_flags: u32, fields: &[u32]) -> Vec<u8> {
        let mut b = version_flags.to_be_bytes().to_vec();
        fields.iter().for_each(|f| b.extend(f.to_be_bytes()));
        boxed(kind, &b)
    }

    pub fn init_moov() -> Vec<u8> {
        let stbl = boxed(
            b"stbl",
            &[full(b"stsd", 0, &[0]), full(b"stts", 0, &[0])].concat(),
        );
        let minf = boxed(b"minf", &stbl);
        let mdia = boxed(
            b"mdia",
            &[full(b"mdhd", 0, &[0, 0, 90_000, 0, 0]), minf].concat(),
        );
        let trak = boxed(
            b"trak",
            &[
                full(b"tkhd", 3, &[0, 0, 1, 0, 0, 0]),
                boxed(b"edts", &[]),
                mdia,
            ]
            .concat(),
        );
        let mvex = boxed(b"mvex", &full(b"trex", 0, &[1, 1, 3000, 0, 0x1_0000]));
        boxed(
            b"moov",
            &[full(b"mvhd", 0, &[0, 0, 1000, 0]), trak, mvex].concat(),
        )
    }

    /// One-sample fragment as ffmpeg writes it, `moof` then `mdat`.
    pub fn fragment(time: u64, payload: &[u8], keyframe: bool) -> (Vec<u8>, Vec<u8>) {
        let tfhd = full(
            b"tfhd",
            0x2_0038,
            &[1, 3000, payload.len() as u32, 0x101_0000],
        );
        let tfdt = full(b"tfdt", 0x100_0000, &[(time >> 32) as u32, time as u32]);
        let build = |offset| {
            let trun = full(
                b"trun",
                0x5,
                &[1, offset, if keyframe { 0x200_0000 } else { 0x101_0000 }],
            );
            boxed(
                b"moof",
                &[
                    full(b"mfhd", 0, &[1]),
                    boxed(b"traf", &[tfhd.clone(), tfdt.clone(), trun].concat()),
                ]
                .concat(),
            )
        };
        let moof = build(build(0).len() as u32 + 8);
        (moof, boxed(b"mdat", payload))
    }

    #[test]
    fn splits_boxes_fed_byte_by_byte() {
        let (moof, mdat) = fragment(0, b"hello", true);
        let stream = [init_moov(), moof.clone(), mdat].concat();
        let mut s = Splitter::default();
        let mut got = vec![];
        for b in stream {
            s.push(&[b]);
            while let Some((kind, data)) = s.next_box().unwrap() {
                got.push((kind, data));
            }
        }
        assert_eq!(
            got.iter().map(|g| &g.0).collect::<Vec<_>>(),
            [b"moov", b"moof", b"mdat"]
        );
        assert_eq!(got[1].1, moof);
        assert_eq!(&got[2].1[8..], b"hello");
    }

    #[test]
    fn rejects_garbage() {
        let mut s = Splitter::default();
        s.push(&[0, 0, 0, 2, 1, 2, 3, 4]);
        assert!(s.next_box().is_err());
        assert!(
            parse_moof(
                &boxed(b"moof", &[0, 0, 0, 99, 1, 2, 3, 4]),
                &parse_moov(&init_moov()).unwrap()
            )
            .is_err()
        );
    }

    #[test]
    fn reads_and_moves_fragments() {
        let track = parse_moov(&init_moov()).unwrap();
        assert_eq!(track.timescale, 90_000);
        let (mut moof, _) = fragment(1 << 33, b"hello", true);
        let m = parse_moof(&moof, &track).unwrap();
        assert_eq!(m.decode_time, 1 << 33);
        assert_eq!(
            m.samples,
            [Sample {
                offset: moof.len() as u64 + 8,
                size: 5,
                duration: 3000,
                keyframe: true
            }]
        );
        set_decode_time(&mut moof, 42).unwrap();
        assert_eq!(parse_moof(&moof, &track).unwrap().decode_time, 42);
        let (moof, _) = fragment(0, b"x", false);
        assert!(!parse_moof(&moof, &track).unwrap().samples[0].keyframe);
    }

    #[test]
    fn headers_adopt_the_parameter_sets_in_the_stream() {
        let wrap = |entry: &[u8; 4], config: Vec<u8>| {
            let entry = boxed(entry, &[vec![0; 78], config].concat());
            let stsd = boxed(b"stsd", &[vec![0, 0, 0, 0, 0, 0, 0, 1], entry].concat());
            boxed(
                b"moov",
                &boxed(
                    b"trak",
                    &boxed(b"mdia", &boxed(b"minf", &boxed(b"stbl", &stsd))),
                ),
            )
        };
        let nal = |n: &[u8]| [&(n.len() as u32).to_be_bytes(), n].concat();

        let old = wrap(
            b"avc1",
            boxed(
                b"avcC",
                &[
                    1, 100, 0, 31, 255, 0xe1, 0, 4, 0x67, 100, 0, 31, 1, 0, 2, 0x68, 1, 0xfd, 0xf8,
                ],
            ),
        );
        let (sps, pps) = ([0x67, 100, 12, 40, 9], [0x68, 7, 7]);
        let sample = [nal(&sps), nal(&pps), nal(&[0x65, 1])].concat();
        let new = wrap(
            b"avc1",
            boxed(
                b"avcC",
                &[
                    &[1, 100, 12, 40, 255, 0xe1, 0, 5][..],
                    &sps,
                    &[1, 0, 3],
                    &pps,
                    &[0xfd, 0xf8],
                ]
                .concat(),
            ),
        );
        assert_eq!(adopt_parameter_sets(&old, &sample).unwrap(), new);
        // x264 keeps them out of the stream; nothing to change then.
        assert_eq!(adopt_parameter_sets(&old, &nal(&[0x65, 1])).unwrap(), old);

        let (vps, pps) = ([0x40, 1, 5], [0x44, 1, 6]);
        let sps = [
            0x42, 1, 1, 1, 0x60, 0, 0, 3, 0, 0xb0, 0, 0, 3, 0, 0, 3, 0, 120, 9,
        ];
        let sample = [nal(&vps), nal(&sps), nal(&pps)].concat();
        let made = adopt_parameter_sets(&wrap(b"hev1", boxed(b"hvcC", &[1; 23])), &sample).unwrap();
        let at = made.windows(4).position(|w| w == b"hvcC").unwrap() + 4;
        assert!(made.windows(4).any(|w| w == b"hvc1"));
        assert_eq!(
            made[at + 1..at + 13],
            [1, 0x60, 0, 0, 0, 0xb0, 0, 0, 0, 0, 0, 120]
        );
        assert_eq!(made[at + 22..at + 31], [3, 0xa0, 0, 1, 0, 3, 0x40, 1, 5]);

        let old = wrap(b"av01", boxed(b"av1C", &[0x81, 8, 12, 0, 0x0a, 1, 1]));
        let new = wrap(b"av01", boxed(b"av1C", &[0x81, 8, 12, 0, 0x0a, 2, 7, 7]));
        assert_eq!(
            adopt_parameter_sets(&old, &[0x12, 0, 0x0a, 2, 7, 7, 0x32, 1, 0]).unwrap(),
            new
        );
        assert!(adopt_parameter_sets(&old, &[0x0a, 200, 1]).is_err());
    }

    #[test]
    fn builds_a_normal_moov() {
        let s = |offset, duration, keyframe| Sample {
            offset,
            size: 10,
            duration,
            keyframe,
        };
        let samples = [
            s(100, 3000, true),
            s(110, 3000, false),
            s(200, 6000, false),
            s(300, 3000, true),
        ];
        let moov = build_moov(&init_moov(), &samples, 0).unwrap();
        assert!(find(&moov, &[b"mvex"]).is_err());
        assert!(find(&moov, &[b"trak", b"edts"]).is_err());
        assert!((moov_duration(&moov).unwrap() - 15_000.0 / 90_000.0).abs() < 1e-9);
        assert_eq!(u32_at(find(&moov, &[b"mvhd"]).unwrap(), 24).unwrap(), 166);
        assert_eq!(
            u32_at(find(&moov, &[b"trak", b"tkhd"]).unwrap(), 28).unwrap(),
            166
        );
        let stbl = find(&moov, &[b"trak", b"mdia", b"minf", b"stbl"]).unwrap();
        let words = |k| {
            find(stbl, &[k]).unwrap()[12..]
                .chunks(4)
                .map(|c| u32::from_be_bytes(c.try_into().unwrap()))
                .collect::<Vec<_>>()
        };
        assert_eq!(words(b"stts"), [3, 2, 3000, 1, 6000, 1, 3000]);
        assert_eq!(words(b"stss"), [2, 1, 4]);
        assert_eq!(words(b"stsc"), [2, 1, 2, 1, 2, 1, 1]);
        assert_eq!(words(b"co64"), [3, 0, 100, 0, 200, 0, 300]);
        assert_eq!(words(b"stsz"), [0, 4, 10, 10, 10, 10]);
    }
}
