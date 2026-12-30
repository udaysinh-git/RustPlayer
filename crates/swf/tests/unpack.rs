use std::io::Write;

fn body() -> Vec<u8> {
    // Empty stage rectangle, 12 fps, one frame, ShowFrame, End.
    vec![0, 0, 12, 1, 0, 0x40, 0, 0, 0]
}

fn file(signature: &[u8; 3], size: usize, rest: &[u8]) -> Vec<u8> {
    let mut out = signature.to_vec();
    out.push(13);
    out.extend((size as u32 + 8).to_le_bytes());
    out.extend(rest);
    out
}

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

#[test]
fn reads_all_three_formats() {
    let body = body();
    let mut lzma = Vec::new();
    lzma_rs::lzma_compress(&mut &body[..], &mut lzma).unwrap();
    // SWF stores the packed size first and leaves out LZMA's 8 byte size field.
    let mut packed = (lzma.len() as u32 - 13).to_le_bytes().to_vec();
    packed.extend(&lzma[..5]);
    packed.extend(&lzma[13..]);

    for bytes in [
        file(b"FWS", body.len(), &body),
        file(b"CWS", body.len(), &zlib(&body)),
        file(b"ZWS", body.len(), &packed),
    ] {
        let movie = rp_swf::parse(&bytes).unwrap();
        assert_eq!((movie.frame_rate, movie.timeline.len(), movie.damaged), (12.0, 1, 0));
    }
}

#[test]
fn unpacking_stops_at_the_declared_size() {
    let bomb = zlib(&vec![0; 50_000_000]);
    assert!(rp_swf::parse(&file(b"CWS", 100, &bomb)).is_ok());
    assert!(rp_swf::parse(&file(b"CWS", u32::MAX as usize - 8, &bomb)).is_err());
}

#[test]
fn rejects_other_files() {
    for bytes in [&b""[..], b"FW", b"FWS", b"MZ\x90\0", b"ZWS\x0d\xff\0\0\0"] {
        assert!(rp_swf::parse(bytes).is_err());
    }
}
