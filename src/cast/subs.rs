//! Subtitle files for TVs: reads SRT or WebVTT and writes either, since Chromecasts take only WebVTT and DLNA devices mostly SRT.

/// Start and end in milliseconds, and the text lines.
#[derive(Debug, PartialEq)]
pub struct Cue {
    start: u64,
    end: u64,
    text: String,
}

/// `[hh:]mm:ss,mmm` or `[hh:]mm:ss.mmm` in milliseconds.
fn millis(s: &str) -> Option<u64> {
    let (clock, ms) = s.trim().split_once([',', '.'])?;
    let secs = clock.split(':').try_fold(0u64, |t, p| t.checked_mul(60)?.checked_add(p.trim().parse().ok()?))?;
    secs.checked_mul(1000)?.checked_add(ms.parse::<u64>().ok().filter(|&m| m < 1000)?)
}

/// Only switch away from UTF-8 when a byte order mark identifies UTF-16.
fn decode(file: &[u8]) -> std::borrow::Cow<'_, str> {
    let (order, bytes) = match file {
        [0xff, 0xfe, rest @ ..] => (u16::from_le_bytes as fn([u8; 2]) -> u16, rest),
        [0xfe, 0xff, rest @ ..] => (u16::from_be_bytes as fn([u8; 2]) -> u16, rest),
        _ => return String::from_utf8_lossy(file),
    };
    let (pairs, tail) = bytes.as_chunks::<2>();
    let mut text: String = char::decode_utf16(pairs.iter().copied().map(order))
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
    if !tail.is_empty() {
        text.push(char::REPLACEMENT_CHARACTER);
    }
    text.into()
}

/// Cues of an SRT or WebVTT file, shifted by `delay` seconds; empty when it is neither.
pub fn parse(file: &[u8], delay: f64) -> Vec<Cue> {
    let text = decode(file).replace("\r\n", "\n").replace('\r', "\n");
    // The empty line between cues may hold spaces.
    let text = text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
    let shift = |t: u64| (t as f64 + delay * 1000.0).max(0.0) as u64;
    text.trim_start_matches('\u{feff}')
        .split("\n\n")
        .filter_map(|block| {
            let (head, text) = block.split_once("-->").map(|(a, b)| (a.lines().last().unwrap_or(a), b))?;
            let (end, text) = text.split_once('\n').unwrap_or((text, ""));
            // WebVTT puts cue settings after the end time.
            let (start, end) = (shift(millis(head)?), shift(millis(end.split_whitespace().next()?)?));
            let text = text.trim();
            (end > start && !text.is_empty()).then(|| Cue { start, end, text: text.into() })
        })
        .collect()
}

fn clock(ms: u64, sep: char) -> String {
    let s = ms / 1000;
    format!("{:02}:{:02}:{:02}{sep}{:03}", s / 3600, s / 60 % 60, s % 60, ms % 1000)
}

pub fn to_vtt(cues: &[Cue]) -> String {
    let body: String = cues.iter().map(|c| format!("{} --> {}\n{}\n\n", clock(c.start, '.'), clock(c.end, '.'), c.text)).collect();
    format!("WEBVTT\n\n{body}")
}

pub fn to_srt(cues: &[Cue]) -> String {
    cues.iter().enumerate().map(|(i, c)| format!("{}\n{} --> {}\n{}\n\n", i + 1, clock(c.start, ','), clock(c.end, ','), c.text)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_subtitles_preserve_text_and_delay_in_both_byte_orders() {
        let srt = "\u{feff}1\r\n00:00:01,125 --> 00:00:02,625\r\nCafé 東京 🐈\r\n";
        for encode in [u16::to_le_bytes, u16::to_be_bytes] {
            let file: Vec<_> = srt.encode_utf16().flat_map(encode).collect();
            let cues = parse(&file, 0.5);
            assert_eq!(to_vtt(&cues), "WEBVTT\n\n00:00:01.625 --> 00:00:03.125\nCafé 東京 🐈\n\n");
            assert_eq!(to_srt(&cues), "1\n00:00:01,625 --> 00:00:03,125\nCafé 東京 🐈\n\n");
        }
    }

    #[test]
    fn malformed_text_does_not_discard_webvtt_cues() {
        let vtt = "WEBVTT\n\n00:01.000 --> 00:02.000\nHi";
        let mut utf16: Vec<_> = std::iter::once(0xfeff).chain(vtt.encode_utf16()).flat_map(u16::to_le_bytes).collect();
        utf16.extend([0x00, 0xd8, 0x41]); // unpaired surrogate and a truncated code unit
        let mut utf8 = vtt.as_bytes().to_vec();
        utf8.extend([0xff, 0xfe]);
        for file in [utf16, utf8] {
            assert_eq!(to_srt(&parse(&file, 0.0)), "1\n00:00:01,000 --> 00:00:02,000\nHi��\n\n");
        }
    }

    #[test]
    fn srt_to_vtt() {
        let srt = b"\xef\xbb\xbf1\r\n00:00:01,500 --> 00:00:03,000\r\nHello\r\nthere\r\n \r\n2\r\n01:00:00,000 --> 01:00:01,000\r\nBye\r\n";
        assert_eq!(to_vtt(&parse(srt, 0.0)), "WEBVTT\n\n00:00:01.500 --> 00:00:03.000\nHello\nthere\n\n01:00:00.000 --> 01:00:01.000\nBye\n\n");
    }

    #[test]
    fn vtt_to_srt_with_delay() {
        let vtt = b"WEBVTT\n\nNOTE x\n\nid\n00:01.000 --> 00:02.000 align:start\nHi\n";
        assert_eq!(to_srt(&parse(vtt, 0.5)), "1\n00:00:01,500 --> 00:00:02,500\nHi\n\n");
        assert_eq!(to_srt(&parse(vtt, -1.5)), "1\n00:00:00,000 --> 00:00:00,500\nHi\n\n", "never before the start");
    }

    #[test]
    fn junk_has_no_cues() {
        for junk in [&b""[..], b"[Script Info]\nDialogue: 0,0:00:01.00,0:00:02.00,,Hi", b"a --> b\nx", b"99999999999999999999:00:00,000 --> 1,0\nx", b"-->"] {
            assert!(parse(junk, 0.0).is_empty(), "{}", String::from_utf8_lossy(junk));
        }
    }
}
