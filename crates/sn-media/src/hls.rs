//! FFmpeg's HLS media playlists read strictly and written back with blob URLs (DESIGN 4.9.4
//! step 5, THREAT-MODEL section 9): only the lines FFmpeg's HLS muxer generates for a VOD rung in
//! fMP4 are accepted, every other tag is an error, and every URI is a plain name of the job's
//! own output that the caller turns into a blob URL. The master playlist is the parent's own,
//! written from what was made; FFmpeg's is never read.

use std::collections::HashSet;

/// The least number of segments a playlist may list, whatever the limit: more than a 60 s clip
/// makes at 6 s each, with room for short trailing ones.
pub(crate) const MIN_SEGMENTS: usize = 64;

/// Why a playlist is refused. Too many segments is not a fault of the upload: the limit the
/// operator set decides how many a clip may make, and the caller says which.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PlaylistError {
    TooManySegments(usize),
    Other(String),
}

impl From<String> for PlaylistError {
    fn from(text: String) -> PlaylistError {
        PlaylistError::Other(text)
    }
}

impl std::fmt::Display for PlaylistError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlaylistError::TooManySegments(max) => write!(f, "more than {max} segments"),
            PlaylistError::Other(text) => f.write_str(text),
        }
    }
}

/// A playlist line as it is written back: a tag kept as read, or a URI to replace.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    Tag(String),
    Uri(String),
}

/// A media playlist FFmpeg wrote for one rung, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MediaPlaylist {
    lines: Vec<Line>,
}

/// One variant of the master playlist: its peak bandwidth in bit/s, its size, its playlist's URL.
pub(crate) struct Variant {
    pub(crate) bandwidth: u64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// The RFC 6381 codecs of the rung, read from its init segment (`codecs`).
    pub(crate) codecs: String,
    pub(crate) url: String,
}

/// The `CODECS` value of a rung from its init segment: `avc1.PPCCLL` from the `avcC` box
/// (profile, compatibility flags, level), then `mp4a.OO.A` from the `esds` box (object type and
/// audio object type) when the rung has audio. FFmpeg writes both boxes for this ladder; an init
/// without `avcC` or with an `esds` that does not parse is refused.
pub(crate) fn codecs(init: &[u8]) -> Result<String, String> {
    let avc = find(init, b"avcC").ok_or("no avcC box in the init segment")?;
    let Some(&[_, profile, compatibility, level]) = init.get(avc + 4..avc + 8) else {
        return Err("the avcC box is cut short".to_owned());
    };
    let mut out = format!("avc1.{profile:02x}{compatibility:02x}{level:02x}");
    if let Some(esds) = find(init, b"esds") {
        let body = init.get(esds + 8..).ok_or("the esds box is cut short")?;
        let (oti, aot) = esds_codec(body).ok_or("the esds box does not parse")?;
        out.push_str(&format!(",mp4a.{oti:x}.{aot}"));
    }
    Ok(out)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// An MPEG-4 descriptor at `at`: its tag, and where its body starts and ends.
fn descriptor(b: &[u8], at: usize) -> Option<(u8, usize, usize)> {
    let tag = *b.get(at)?;
    let (mut len, mut i) = (0usize, at + 1);
    for _ in 0..4 {
        let byte = *b.get(i)?;
        i += 1;
        len = (len << 7) | usize::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            return Some((tag, i, i.checked_add(len)?.min(b.len())));
        }
    }
    None
}

/// The object type indication and audio object type of an `esds` body (after version and flags):
/// ES_Descriptor (tag 3), DecoderConfigDescriptor (tag 4), DecoderSpecificInfo (tag 5).
fn esds_codec(b: &[u8]) -> Option<(u8, u8)> {
    let (tag, start, _) = descriptor(b, 0)?;
    if tag != 3 {
        return None;
    }
    let flags = *b.get(start + 2)?;
    let mut at = start + 3;
    if flags & 0x80 != 0 {
        at += 2;
    }
    if flags & 0x40 != 0 {
        at += 1 + usize::from(*b.get(at)?);
    }
    if flags & 0x20 != 0 {
        at += 2;
    }
    let (tag, start, end) = descriptor(b, at)?;
    if tag != 4 {
        return None;
    }
    let oti = *b.get(start)?;
    let (tag, info, _) = descriptor(b, start + 13)?;
    if tag != 5 || start + 13 >= end {
        return None;
    }
    let first = *b.get(info)?;
    let aot = match first >> 3 {
        31 => 32 + (((first & 7) << 3) | (*b.get(info + 1)? >> 5)),
        n => n,
    };
    Some((oti, aot))
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.len() <= 12 && s.bytes().all(|b| b.is_ascii_digit())
}

/// `seg_` and five digits, then `.m4s`: the name `-hls_segment_filename` gives.
fn segment_name(s: &str) -> bool {
    s.strip_prefix("seg_")
        .and_then(|r| r.strip_suffix(".m4s"))
        .is_some_and(|n| n.len() == 5 && digits(n))
}

/// `init.mp4`, or `init_<n>.mp4`, which FFmpeg writes for the n-th variant of a ladder.
fn init_name(s: &str) -> bool {
    s.strip_prefix("init")
        .and_then(|r| r.strip_suffix(".mp4"))
        .is_some_and(|n| {
            n.is_empty()
                || n.strip_prefix('_')
                    .is_some_and(|n| n.len() <= 3 && digits(n))
        })
}

/// The duration of `#EXTINF:<seconds>,` with no title.
fn extinf(rest: &str) -> bool {
    let Some(number) = rest.strip_suffix(',') else {
        return false;
    };
    let mut parts = number.splitn(2, '.');
    let whole = parts.next().unwrap_or_default();
    let fraction = parts.next();
    digits(whole) && fraction.is_none_or(|f| f.len() <= 9 && (f.is_empty() || digits(f)))
}

/// The lines of a playlist without line ends and blank lines; the first must be `#EXTM3U`.
fn lines(text: &str) -> Result<Vec<&str>, String> {
    let lines: Vec<&str> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .filter(|l| !l.is_empty())
        .collect();
    if lines.first() != Some(&"#EXTM3U") {
        return Err("the playlist does not start with #EXTM3U".to_owned());
    }
    Ok(lines)
}

impl MediaPlaylist {
    /// Accepts `#EXTM3U`, `#EXT-X-VERSION`, `#EXT-X-TARGETDURATION` and `#EXT-X-MEDIA-SEQUENCE`
    /// with a number, `#EXT-X-PLAYLIST-TYPE:VOD`, `#EXT-X-INDEPENDENT-SEGMENTS`, one
    /// `#EXT-X-MAP:URI="<init>"` before the first segment, `#EXTINF:<seconds>,` each followed by
    /// one segment name, and a final `#EXT-X-ENDLIST`. Anything else is refused.
    pub(crate) fn parse(text: &str, max_segments: usize) -> Result<MediaPlaylist, PlaylistError> {
        let mut out = Vec::new();
        let mut map_seen = false;
        let mut pending_inf = false;
        let mut ended = false;
        let mut segments = HashSet::new();
        for line in lines(text)? {
            if ended {
                return Err(format!("{line:?} after #EXT-X-ENDLIST").into());
            }
            if pending_inf {
                if !segment_name(line) || !segments.insert(line.to_owned()) {
                    return Err(format!("{line:?} is not a new segment name").into());
                }
                if segments.len() > max_segments {
                    return Err(PlaylistError::TooManySegments(max_segments));
                }
                out.push(Line::Uri(line.to_owned()));
                pending_inf = false;
                continue;
            }
            let numbered = [
                "#EXT-X-VERSION:",
                "#EXT-X-TARGETDURATION:",
                "#EXT-X-MEDIA-SEQUENCE:",
            ]
            .iter()
            .any(|p| line.strip_prefix(p).is_some_and(digits));
            if line == "#EXTM3U" && out.is_empty()
                || numbered
                || line == "#EXT-X-PLAYLIST-TYPE:VOD"
                || line == "#EXT-X-INDEPENDENT-SEGMENTS"
            {
                out.push(Line::Tag(line.to_owned()));
            } else if let Some(uri) = line
                .strip_prefix("#EXT-X-MAP:URI=\"")
                .and_then(|r| r.strip_suffix('"'))
            {
                if map_seen || !segments.is_empty() || !init_name(uri) {
                    return Err(format!("{line:?} is not the one init of the playlist").into());
                }
                map_seen = true;
                out.push(Line::Tag("#EXT-X-MAP:URI=".to_owned()));
                out.push(Line::Uri(uri.to_owned()));
            } else if line.strip_prefix("#EXTINF:").is_some_and(extinf) {
                if !map_seen {
                    return Err("a segment before #EXT-X-MAP".to_owned().into());
                }
                out.push(Line::Tag(line.to_owned()));
                pending_inf = true;
            } else if line == "#EXT-X-ENDLIST" {
                out.push(Line::Tag(line.to_owned()));
                ended = true;
            } else {
                return Err(format!("unexpected line {line:?}").into());
            }
        }
        if !ended || segments.is_empty() || pending_inf {
            return Err("the playlist is not a finished list of segments"
                .to_owned()
                .into());
        }
        Ok(MediaPlaylist { lines: out })
    }

    /// The init name, then the segment names, in playlist order.
    pub(crate) fn names(&self) -> Vec<&str> {
        self.lines
            .iter()
            .filter_map(|l| match l {
                Line::Uri(u) => Some(u.as_str()),
                Line::Tag(_) => None,
            })
            .collect()
    }

    /// Each segment's name and length in milliseconds, in playlist order.
    pub(crate) fn segments(&self) -> Vec<(&str, u32)> {
        let mut out = Vec::new();
        let mut length = None;
        for line in &self.lines {
            match line {
                Line::Tag(tag) => {
                    if let Some(rest) = tag.strip_prefix("#EXTINF:") {
                        length = Some(extinf_ms(rest));
                    }
                }
                Line::Uri(name) => {
                    if let Some(ms) = length.take() {
                        out.push((name.as_str(), ms));
                    }
                }
            }
        }
        out
    }

    /// The target duration in milliseconds (`#EXT-X-TARGETDURATION`, whole seconds); 0 without one.
    pub(crate) fn target_ms(&self) -> u32 {
        self.lines
            .iter()
            .find_map(|l| match l {
                Line::Tag(tag) => tag.strip_prefix("#EXT-X-TARGETDURATION:"),
                Line::Uri(_) => None,
            })
            .and_then(|s| s.parse::<u32>().ok())
            .map_or(0, |s| s.saturating_mul(1000))
    }

    /// The length the playlist plays: the sum of its segments' lengths.
    pub(crate) fn duration_ms(&self) -> u32 {
        self.segments()
            .iter()
            .fold(0u32, |sum, (_, ms)| sum.saturating_add(*ms))
    }

    /// The playlist with every name replaced by `url(name)`.
    pub(crate) fn render(&self, url: impl Fn(&str) -> Option<String>) -> Result<String, String> {
        render(&self.lines, url)
    }
}

/// The milliseconds of a checked `<seconds>,`, rounded.
fn extinf_ms(rest: &str) -> u32 {
    let number = rest.strip_suffix(',').unwrap_or(rest);
    let seconds: f64 = number.parse().unwrap_or(0.0);
    let ms = (seconds * 1000.0).round();
    if ms >= f64::from(u32::MAX) {
        u32::MAX
    } else if ms > 0.0 {
        ms as u32
    } else {
        0
    }
}

/// A rung's peak bandwidth for `BANDWIDTH`, in bit/s, as RFC 8216 section 4.3.4.2 defines it:
/// the highest rate over every contiguous run of segments whose total length is between 0.5 and
/// 1.5 times `target_ms`, the playlist's target duration. A short last segment is so measured
/// together with its neighbour, never alone and never left out. When no run qualifies, the rate
/// of all the segments together, rounded up. `segments` holds each segment's (milliseconds, bytes).
pub(crate) fn peak_bandwidth(segments: &[(u32, u64)], target_ms: u32) -> u64 {
    let rate = |ms: u64, bytes: u64| bytes.saturating_mul(8000).div_ceil(ms.max(1));
    let target = u64::from(target_ms);
    let mut peak = None;
    for start in 0..segments.len() {
        let (mut ms, mut bytes) = (0u64, 0u64);
        for &(length, size) in segments.get(start..).unwrap_or_default() {
            ms += u64::from(length);
            bytes = bytes.saturating_add(size);
            if 2 * ms > 3 * target {
                break;
            }
            if 2 * ms >= target {
                peak = peak.max(Some(rate(ms, bytes)));
            }
        }
    }
    peak.unwrap_or_else(|| {
        let (ms, bytes) = segments.iter().fold((0u64, 0u64), |(m, b), &(ms, bytes)| {
            (m + u64::from(ms), b.saturating_add(bytes))
        });
        rate(ms, bytes)
    })
}

/// The master playlist naming each variant, in the order given.
pub(crate) fn master(variants: &[Variant]) -> String {
    let mut text = String::from("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n");
    for v in variants {
        text.push_str(&format!(
            "#EXT-X-STREAM-INF:BANDWIDTH={},RESOLUTION={}x{},CODECS=\"{}\"\n{}\n",
            v.bandwidth.max(1),
            v.width,
            v.height,
            v.codecs,
            v.url
        ));
    }
    text
}

/// Lines joined with `\n` and a final newline. The init's URI goes back inside its tag's quotes.
fn render(lines: &[Line], url: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut text = String::new();
    let mut open_map = false;
    for line in lines {
        match line {
            Line::Tag(tag) if tag == "#EXT-X-MAP:URI=" => {
                text.push_str(tag);
                open_map = true;
            }
            Line::Tag(tag) => {
                text.push_str(tag);
                text.push('\n');
            }
            Line::Uri(name) => {
                let to = url(name).ok_or_else(|| format!("no URL for {name:?}"))?;
                if open_map {
                    text.push('"');
                    text.push_str(&to);
                    text.push_str("\"\n");
                    open_map = false;
                } else {
                    text.push_str(&to);
                    text.push('\n');
                }
            }
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The media playlist FFmpeg 9.1 writes for the 720 rung of an 8 s clip with the golden
    /// argument list of DESIGN 4.9.4.
    const MEDIA: &str = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:0\n\
#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-MAP:URI=\"init_0.mp4\"\n\
#EXTINF:6.000000,\nseg_00000.m4s\n#EXTINF:2.000000,\nseg_00001.m4s\n#EXT-X-ENDLIST\n";

    fn url(name: &str) -> Option<String> {
        Some(format!("https://media.test/m/{name}.blob"))
    }

    /// A playlist of `n` segments of 6 seconds, as FFmpeg writes it.
    fn long(n: usize) -> String {
        let mut text = String::from(
            "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:0\n\
#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-MAP:URI=\"init_0.mp4\"\n",
        );
        for i in 0..n {
            text.push_str(&format!("#EXTINF:6.000000,\nseg_{i:05}.m4s\n"));
        }
        text.push_str("#EXT-X-ENDLIST\n");
        text
    }

    /// The playlist of a video as long as the configuration allows must be read: a limit of ten
    /// minutes makes 101 segments, more than the 64 a minute makes.
    #[test]
    fn a_playlist_may_hold_the_segments_the_limit_makes() {
        assert!(MediaPlaylist::parse(&long(MIN_SEGMENTS), MIN_SEGMENTS).is_ok());
        assert!(matches!(
            MediaPlaylist::parse(&long(MIN_SEGMENTS + 1), MIN_SEGMENTS),
            Err(PlaylistError::TooManySegments(_))
        ));
        assert!(MediaPlaylist::parse(&long(101), 105).is_ok());
        assert!(matches!(
            MediaPlaylist::parse(&long(106), 105),
            Err(PlaylistError::TooManySegments(_))
        ));
    }

    #[test]
    fn media_playlist_golden() {
        let parsed = MediaPlaylist::parse(MEDIA, MIN_SEGMENTS).unwrap();
        assert_eq!(
            parsed.names(),
            ["init_0.mp4", "seg_00000.m4s", "seg_00001.m4s"]
        );
        assert_eq!(
            parsed.render(url).unwrap(),
            "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:0\n\
#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-INDEPENDENT-SEGMENTS\n\
#EXT-X-MAP:URI=\"https://media.test/m/init_0.mp4.blob\"\n\
#EXTINF:6.000000,\nhttps://media.test/m/seg_00000.m4s.blob\n\
#EXTINF:2.000000,\nhttps://media.test/m/seg_00001.m4s.blob\n#EXT-X-ENDLIST\n"
        );
        let crlf = MEDIA.replace('\n', "\r\n");
        assert_eq!(MediaPlaylist::parse(&crlf, MIN_SEGMENTS).unwrap(), parsed);
    }

    #[test]
    fn master_golden_and_segment_lengths() {
        let parsed = MediaPlaylist::parse(MEDIA, MIN_SEGMENTS).unwrap();
        assert_eq!(
            parsed.segments(),
            [("seg_00000.m4s", 6_000), ("seg_00001.m4s", 2_000)]
        );
        assert_eq!(parsed.duration_ms(), 8_000);
        let variant = |bandwidth, width, height, rung: &str| Variant {
            bandwidth,
            width,
            height,
            codecs: "avc1.4d401f,mp4a.40.2".to_owned(),
            url: format!("https://media.test/m/{rung}.m3u8"),
        };
        assert_eq!(
            master(&[
                variant(872_249, 480, 854, "480"),
                variant(1_739_587, 720, 1280, "720"),
                variant(0, 360, 640, "360"),
            ]),
            "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n\
#EXT-X-STREAM-INF:BANDWIDTH=872249,RESOLUTION=480x854,CODECS=\"avc1.4d401f,mp4a.40.2\"\nhttps://media.test/m/480.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=1739587,RESOLUTION=720x1280,CODECS=\"avc1.4d401f,mp4a.40.2\"\nhttps://media.test/m/720.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=1,RESOLUTION=360x640,CODECS=\"avc1.4d401f,mp4a.40.2\"\nhttps://media.test/m/360.m3u8\n"
        );
    }

    /// The codecs come from the `avcC` box's profile, compatibility and level bytes and from the
    /// `esds` box's object type and audio object type; without `esds` there is no audio entry,
    /// and an init without `avcC` or with a broken `esds` is refused.
    #[test]
    fn codecs_from_init_boxes() {
        let avcc: &[u8] = &[0, 0, 0, 0x10, b'a', b'v', b'c', b'C', 1, 0x64, 0x00, 0x1f];
        let esds: &[u8] = &[
            0, 0, 0, 0x27, b'e', b's', b'd', b's', 0, 0, 0, 0, 0x03, 0x19, 0x00, 0x01, 0x00, 0x04,
            0x11, 0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x05, 0x02, 0x12, 0x10, 0x06, 0x01,
            0x02,
        ];
        assert_eq!(codecs(avcc).unwrap(), "avc1.64001f");
        assert_eq!(
            codecs(&[avcc, esds].concat()).unwrap(),
            "avc1.64001f,mp4a.40.2"
        );
        assert!(codecs(esds).is_err());
        let broken = &esds[..esds.len() - 6];
        assert!(codecs(&[avcc, broken].concat()).is_err());
    }

    /// RFC 8216 section 4.3.4.2: the peak is over every contiguous run of segments lasting 0.5 to
    /// 1.5 target durations. A short last segment is measured with its neighbour, never alone and
    /// never left out; a clip with no such run gets its overall rate. A rate is rounded up, never
    /// stated under what the segments need.
    #[test]
    fn bandwidth_over_runs_of_half_to_one_and_a_half_targets() {
        assert_eq!(
            peak_bandwidth(&[(6_000, 750_000), (2_000, 500_000), (40, 100_000)], 6_000),
            1_343_284
        );
        assert_eq!(
            peak_bandwidth(&[(6_000, 600_000), (6_000, 600_000), (100, 300_000)], 6_000),
            1_180_328
        );
        assert_eq!(
            peak_bandwidth(&[(500, 50_000), (500, 150_000)], 1_000),
            2_400_000
        );
        assert_eq!(peak_bandwidth(&[(200, 50_000)], 6_000), 2_000_000);
        assert_eq!(peak_bandwidth(&[], 6_000), 0);
        let playlist = MediaPlaylist::parse(MEDIA, MIN_SEGMENTS).unwrap();
        assert_eq!(playlist.target_ms(), 6_000);
    }

    /// Every line FFmpeg would not write is refused: unknown tags, other URIs, names that leave
    /// the folder, a second init, a missing end.
    #[test]
    fn unknown_lines_refused() {
        let swap = |from: &str, to: &str| MEDIA.replace(from, to);
        for bad in [
            swap(
                "#EXT-X-VERSION:7",
                "#EXT-X-VERSION:7\n#EXT-X-KEY:METHOD=AES-128,URI=\"http://x\"",
            ),
            swap("seg_00000.m4s", "http://127.0.0.1:9/seg.ts"),
            swap("seg_00000.m4s", "../seg_00000.m4s"),
            swap("seg_00001.m4s", "seg_00000.m4s"),
            swap("init_0.mp4", "/etc/passwd"),
            swap("init_0.mp4", "init_0.mp4\"\n#EXT-X-MAP:URI=\"init_1.mp4"),
            swap("#EXTINF:6.000000,", "#EXTINF:6.000000,title"),
            swap("#EXT-X-ENDLIST\n", ""),
            swap(
                "#EXT-X-ENDLIST\n",
                "#EXT-X-ENDLIST\n#EXTINF:1.0,\nseg_00009.m4s\n",
            ),
            swap("#EXTM3U\n", ""),
            swap("#EXT-X-MAP:URI=\"init_0.mp4\"\n", ""),
            swap("#EXT-X-PLAYLIST-TYPE:VOD", "#EXT-X-PLAYLIST-TYPE:EVENT"),
            swap("#EXT-X-PLAYLIST-TYPE:VOD", "#EXT-X-DISCONTINUITY"),
        ] {
            assert!(MediaPlaylist::parse(&bad, MIN_SEGMENTS).is_err(), "{bad}");
        }
        assert!(
            MediaPlaylist::parse(MEDIA, MIN_SEGMENTS)
                .unwrap()
                .render(|_| None)
                .is_err()
        );
    }
}
