//! RFC 6381 codec strings, read from the init segment, for `MediaSource`.

/// Payload of the first box at `path`. Sample entries have fixed fields
/// before their boxes, `stsd` has a count.
fn find<'a>(mut b: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    let (want, rest) = path.split_first()?;
    while b.len() >= 8 {
        let len = u32::from_be_bytes(b[..4].try_into().ok()?) as usize;
        if len < 8 || len > b.len() {
            return None;
        }
        if &b[4..8] == *want {
            let skip = match *want {
                b"stsd" => 8,
                b"avc1" | b"avc3" | b"hvc1" | b"hev1" | b"av01" => 78,
                _ => 0,
            };
            let inner = b[8..len].get(skip..)?;
            return if rest.is_empty() {
                Some(inner)
            } else {
                find(inner, rest)
            };
        }
        b = &b[len..];
    }
    None
}

pub fn codec_string(init: &[u8]) -> Option<String> {
    let entries = find(
        init,
        &[b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd"],
    )?;
    for tag in [b"avc1", b"avc3"] {
        if let Some(c) = find(entries, &[tag, b"avcC"]) {
            let c = c.get(1..4)?;
            return Some(format!(
                "{}.{:02x}{:02x}{:02x}",
                std::str::from_utf8(tag).ok()?,
                c[0],
                c[1],
                c[2]
            ));
        }
    }
    for tag in [b"hvc1", b"hev1"] {
        if let Some(c) = find(entries, &[tag, b"hvcC"]) {
            let c = c.get(..13)?;
            let space = ["", "A", "B", "C"][(c[1] >> 6) as usize];
            let tier = if c[1] & 0x20 != 0 { 'H' } else { 'L' };
            let compatible = u32::from_be_bytes(c[2..6].try_into().ok()?).reverse_bits();
            let mut s = format!(
                "{}.{space}{}.{compatible:X}.{tier}{}",
                std::str::from_utf8(tag).ok()?,
                c[1] & 31,
                c[12]
            );
            let constraints = &c[6..12];
            let used = constraints
                .iter()
                .rposition(|b| *b != 0)
                .map_or(0, |i| i + 1);
            constraints[..used]
                .iter()
                .for_each(|b| s += &format!(".{b:X}"));
            return Some(s);
        }
    }
    let c = find(entries, &[b"av01", b"av1C"])?.get(..3)?;
    let tier = if c[2] & 0x80 != 0 { 'H' } else { 'M' };
    let depth = match (c[2] & 0x40 != 0, c[2] & 0x20 != 0) {
        (false, _) => 8,
        (true, false) => 10,
        (true, true) => 12,
    };
    Some(format!(
        "av01.{}.{:02}{tier}.{depth:02}",
        c[1] >> 5,
        c[1] & 31
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        [&(body.len() as u32 + 8).to_be_bytes(), &kind[..], body].concat()
    }
    fn init(entry: &[u8; 4], config: &[u8; 4], c: &[u8]) -> Vec<u8> {
        let e = b(entry, &[vec![0; 78], b(config, c)].concat());
        let mut v = b(b"stsd", &[vec![0; 8], e].concat());
        for k in [b"stbl", b"minf", b"mdia", b"trak", b"moov"] {
            v = b(k, &[b(b"free", b""), v].concat());
        }
        [b(b"ftyp", b"isom"), v].concat()
    }

    #[test]
    fn known_strings() {
        assert_eq!(
            codec_string(&init(b"avc1", b"avcC", &[1, 0x64, 0, 0x28, 0xff])).unwrap(),
            "avc1.640028"
        );
        let h = [1, 1, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 120];
        assert_eq!(
            codec_string(&init(b"hvc1", b"hvcC", &h)).unwrap(),
            "hvc1.1.6.L120.90"
        );
        assert_eq!(
            codec_string(&init(b"av01", b"av1C", &[0x81, 0x08, 0x0c, 0])).unwrap(),
            "av01.0.08M.08"
        );
        let whole = init(b"avc1", b"avcC", &[1, 0x64, 0, 0x28]);
        for n in 0..whole.len() {
            assert_eq!(codec_string(&whole[..n]), None);
        }
    }
}
