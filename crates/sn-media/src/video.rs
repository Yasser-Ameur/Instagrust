//! The video helpers: ffprobe's JSON read defensively, the single place video limits are
//! checked, the ladder, the ffmpeg argument list, and the sandboxed ffprobe and ffmpeg runs
//! (DESIGN 4.9.4).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::UploadPurpose;
use super::worker::{
    ChildOutput, Fail, FailCode, Quota, blocking, check_job_paths, internal, no_reply, run_child,
};
use crate::sandbox::{self, SandboxSpec};

#[derive(Debug, Clone, PartialEq)]
pub struct Probe {
    pub format_name: String,
    /// The container's duration, else the video stream's; None when neither says (a recorder's
    /// WebM, a piped Matroska), which is no fault: the run's own cut bounds the output.
    pub duration_ms: Option<u32>,
    pub width: u32,
    pub height: u32,
    pub rotation: i32,
    /// The index of the one video stream every run maps: the first without the attached picture
    /// mark that has more than one packet, else the first without the mark (`probe`).
    pub video_index: u32,
    /// The index of the first audio stream, mapped the same way; None without audio.
    pub audio_index: Option<u32>,
    pub video_codec: String,
    pub stream_count: u32,
    /// The pixel aspect ratio, width to height; (1, 1) when ffprobe gives none or a nonsense one.
    pub sample_aspect: (u32, u32),
    /// The average frame rate in thousandths of a frame per second, else the rate `probe` measured
    /// from the packets; 0 when unknown.
    pub frame_rate_milli: u32,
    /// Where the chosen video stream's scanned packets end, in milliseconds from the start of the
    /// file as FFmpeg counts it; None when unknown. Audio is cut there (`ffmpeg_args`).
    pub video_end_ms: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rung {
    pub name: &'static str,
    pub width: u32,
    pub height: u32,
    pub video_kbps: u32,
    pub audio_kbps: u32,
    pub profile: &'static str,
}

/// The containers ffprobe may report (DESIGN 4.9.4).
const CONTAINERS: [&str; 2] = ["mov,mp4,m4a,3gp,3g2,mj2", "matroska,webm"];
const MAX_STREAMS: u32 = 4;
const MAX_SIDE: u32 = 4096;
const MIN_SIDE: u32 = 2;
/// A probed duration this far past the limit still passes and is cut: a header rounds, and the
/// decoded length is what counts.
pub const CUT_SLACK_MS: u32 = 1000;
/// The poster's long edge at most.
const POSTER_MAX_SIDE: u32 = 1080;
/// The poster is the first frame at or after this time, else the first frame.
const POSTER_FROM: &str = "0.5";
/// The highest input frame rate accepted, in thousandths (DESIGN 4.9.4), and the renditions' cap.
const MAX_FRAME_RATE_MILLI: u32 = 120_000;
const OUTPUT_FPS_MAX: u32 = 30;
/// The demuxers FFmpeg and ffprobe may use: the two containers `check` accepts. A playlist, a
/// concat script or an image sequence renamed as a video is refused by FFmpeg itself.
pub(crate) const FORMAT_WHITELIST: &str = "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm";
/// The ladder of DESIGN 4.9.4: name, short side, long side, video and audio kbit/s, profile.
const LADDER: [(&str, u32, u32, u32, u32, &str); 3] = [
    ("720", 720, 1280, 1600, 96, "high"),
    ("480", 480, 854, 800, 64, "main"),
    ("360", 360, 640, 450, 48, "main"),
];
/// The single rung of a source under 360 px on its short side.
const SRC_VIDEO_KBPS: u32 = 450;
const SRC_AUDIO_KBPS: u32 = 48;
/// Keyframe interval and segment length in seconds (DESIGN 4.9.4).
const KEYFRAME_S: u32 = 2;
const SEGMENT_S: u32 = 6;
/// ffprobe limits (DESIGN 4.9.4 step 1). ffprobe writes no file, so a small file size limit.
const PROBE_MEMORY_BYTES: u64 = 1 << 30;
const PROBE_CPU_SECONDS: u64 = 35;
const PROBE_OPEN_FILES: u64 = 64;
const PROBE_FILE_BYTES: u64 = 1 << 20;
const PROBE_WALL_TIMEOUT: Duration = Duration::from_secs(30);
/// ffprobe's own empty write folder, beside `in` and `out` in the job folder.
const PROBE_DIR: &str = "probe";
/// ffprobe writes nothing; its folder may hold almost nothing.
const PROBE_QUOTA: Quota = Quota {
    max_files: 4,
    max_bytes: 1 << 20,
    dirs: &[],
};
/// The only folders FFmpeg may make in `out`: the rung folders.
const RUNG_DIRS: &[&str] = &["720", "480", "360", "src"];
/// FFmpeg error lines that mean the upload cannot be read, with the run that showed each here:
/// `Invalid data found when processing input` (ffprobe on bytes that are no media,
/// `not_a_video.bin`), `moov atom not found` (an MP4 cut before its index, `truncated.mp4`).
/// Any other failure of FFmpeg is `internal` and retried, since a call the untested allow list
/// refuses must not fail a job for good.
pub(crate) const CORRUPT_PATTERNS: [&str; 2] = [
    "Invalid data found when processing input",
    "moov atom not found",
];
/// FFmpeg's refusal of a demuxer outside `-format_whitelist`.
const WHITELIST_PATTERN: &str = "not on whitelist";
/// What a call refused by the filter looks like in FFmpeg's stderr.
const FILTER_PATTERNS: [&str; 2] = ["Operation not permitted", "Function not implemented"];
/// The signal of the killing filter (`SECCOMP_RET_KILL_PROCESS` delivers `SIGSYS`).
#[cfg_attr(not(unix), allow(dead_code, reason = "signals exist on unix only"))]
const SIGSYS: i32 = 31;
/// The least per job output quota of FFmpeg: a 60 second clip makes about 40 files.
const TRANSCODE_QUOTA_FILES: u64 = 256;
/// The most files FFmpeg may write for one job, whatever the limit: the longest video the
/// configuration accepts (ten minutes) makes about 320.
const QUOTA_CEILING_FILES: u64 = 1024;
/// The rungs of the ladder at most, for the files a clip makes.
const MAX_RUNGS: u64 = 3;

/// How many segments of `SEGMENT_S` the longest accepted clip makes in one rung, plus headroom
/// for a short tail, and at least what a minute needs: the cap on a playlist.
pub(crate) fn max_segments(max_duration_ms: u32) -> usize {
    let longest = max_duration_ms.saturating_add(CUT_SLACK_MS);
    let segments = usize::try_from(longest.div_ceil(SEGMENT_S * 1000)).unwrap_or(usize::MAX);
    segments.saturating_add(4).max(crate::hls::MIN_SEGMENTS)
}

/// The output quota of one transcode: a segment in each rung, the init and playlist of each rung,
/// the poster and the master, with headroom; not under the floor and not over the ceiling.
pub(crate) fn quota_files(max_duration_ms: u32) -> u64 {
    let segments = u64::try_from(max_segments(max_duration_ms)).unwrap_or(u64::MAX);
    segments
        .saturating_mul(MAX_RUNGS)
        .saturating_add(MAX_RUNGS * 2 + 2 + 16)
        .clamp(TRANSCODE_QUOTA_FILES, QUOTA_CEILING_FILES)
}
/// The poster the parent reads back.
const MAX_POSTER_BYTES: u64 = 16 << 20;
/// The packet scan reads packets of the first 62 s at most: past 61 s the upload is too long.
const PACKET_SCAN_INTERVAL: &str = "%+62";
/// The measured frame rate is the most packets any window of this length holds, less one.
const RATE_WINDOW_S: f64 = 1.0;
/// The measured rate counts this many frames per second less before it meets the cap, since
/// rounded packet times let an honest stream at the cap show a packet more in some window.
const RATE_SLACK_MILLI: u32 = 2_000;
/// ffprobe output above this is refused as a hostile container: a real probe is a few kilobytes.
const MAX_PROBE_JSON_BYTES: usize = 4 << 20;
/// ffmpeg limits (DESIGN 4.9.4 step 4); the poster run shares the wall time budget.
const TRANSCODE_MEMORY_BYTES: u64 = 2 << 30;
/// FFmpeg runs at most this many threads, so its CPU limit is that many times the wall timeout.
const MAX_FFMPEG_THREADS: u32 = 4;
const TRANSCODE_OPEN_FILES: u64 = 64;
const TRANSCODE_WALL_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// ffmpeg prints only errors (`-loglevel error`) and those go to stderr.
const MAX_FFMPEG_STDOUT_BYTES: usize = 64 * 1024;

fn corrupt(detail: impl Into<String>) -> Fail {
    (FailCode::Corrupt, detail.into())
}

/// ffprobe's JSON read alone: the video is the first video stream without the attached picture
/// mark. `probe` refines the choice with the packets (`parse_choosing`).
pub fn parse_ffprobe_json(json: &[u8]) -> Result<Probe, (super::worker::FailCode, String)> {
    parse_choosing(json, &|_| None)
}

/// ffprobe's JSON read with the video chosen as the unmarked video stream whose `length` (in
/// milliseconds, by index) is longest, the first of equal ones; when no unmarked stream has a
/// length, the first unmarked one.
fn parse_choosing(json: &[u8], length: &dyn Fn(u32) -> Option<u32>) -> Result<Probe, Fail> {
    let value: Value =
        serde_json::from_slice(json).map_err(|e| corrupt(format!("ffprobe json: {e}")))?;
    let format = value
        .get("format")
        .and_then(Value::as_object)
        .ok_or_else(|| corrupt("ffprobe json has no format"))?;
    let format_name = format
        .get("format_name")
        .and_then(Value::as_str)
        .ok_or_else(|| corrupt("ffprobe json has no format_name"))?
        .to_string();
    let format_duration = duration_ms(format.get("duration"))?;
    let streams = value
        .get("streams")
        .and_then(Value::as_array)
        .ok_or_else(|| corrupt("ffprobe json has no streams"))?;
    let index = |at: usize, s: &Value| {
        s.get("index")
            .and_then(Value::as_u64)
            .and_then(|i| u32::try_from(i).ok())
            .unwrap_or_else(|| u32::try_from(at).unwrap_or(u32::MAX))
    };
    let audio_index = streams
        .iter()
        .enumerate()
        .find(|(_, s)| codec_type(s) == Some("audio"))
        .map(|(at, s)| index(at, s));
    let unmarked = || {
        streams
            .iter()
            .enumerate()
            .filter(|(_, s)| codec_type(s) == Some("video") && !attached_picture(s))
    };
    let mut longest: Option<(u32, (usize, &Value))> = None;
    for (at, s) in unmarked() {
        if let Some(ms) = length(index(at, s))
            && longest.is_none_or(|(best, _)| ms > best)
        {
            longest = Some((ms, (at, s)));
        }
    }
    let chosen = longest.map(|(_, c)| c).or_else(|| unmarked().next());
    let video_index = chosen.map_or(0, |(at, s)| index(at, s));
    let video = chosen.map(|(_, s)| s);
    let duration_ms = match (format_duration, video) {
        (Some(ms), _) => Some(ms),
        (None, Some(s)) => duration_ms(s.get("duration"))?,
        (None, None) => None,
    };
    let (sample_aspect, frame_rate_milli) =
        video.map_or(((1, 1), 0), |s| (sample_aspect(s), frame_rate(s)));
    let (width, height, rotation, video_codec) = match video {
        None => (0, 0, 0, String::new()),
        Some(s) => {
            let codec = s
                .get("codec_name")
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())
                .ok_or_else(|| corrupt("video stream has no codec_name"))?;
            (
                dimension(s, "width")?,
                dimension(s, "height")?,
                rotation(s)?,
                codec.to_string(),
            )
        }
    };
    Ok(Probe {
        format_name,
        duration_ms,
        width,
        height,
        rotation,
        video_index,
        audio_index,
        video_codec,
        stream_count: u32::try_from(streams.len()).unwrap_or(u32::MAX),
        sample_aspect,
        frame_rate_milli,
        video_end_ms: None,
    })
}

/// `sample_aspect_ratio` as `N:D`; anything else, a zero or a ratio beyond 16 either way is
/// (1, 1), so a nonsense value cannot make the shown size absurd.
fn sample_aspect(stream: &Value) -> (u32, u32) {
    let text = stream
        .get("sample_aspect_ratio")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let parsed = text
        .split_once(':')
        .and_then(|(n, d)| Some((n.trim().parse::<u32>().ok()?, d.trim().parse::<u32>().ok()?)));
    match parsed {
        Some((n, d))
            if n > 0
                && d > 0
                && u64::from(n) <= u64::from(d) * 16
                && u64::from(d) <= u64::from(n) * 16 =>
        {
            (n, d)
        }
        _ => (1, 1),
    }
}

/// `avg_frame_rate` as `N/D` in thousandths, saturating; 0 when unknown. `r_frame_rate` is never
/// read: without an average, ffprobe reports the stream's timebase there (`1000/1` for a
/// recorder's WebM), which is no rate; `probe` measures the packets instead.
fn frame_rate(stream: &Value) -> u32 {
    let text = stream
        .get("avg_frame_rate")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let parsed = text
        .split_once('/')
        .and_then(|(n, d)| Some((n.trim().parse::<u64>().ok()?, d.trim().parse::<u64>().ok()?)));
    match parsed {
        Some((n, d)) if d > 0 => u32::try_from(n.saturating_mul(1000) / d).unwrap_or(u32::MAX),
        _ => 0,
    }
}

fn codec_type(stream: &Value) -> Option<&str> {
    stream.get("codec_type").and_then(Value::as_str)
}

/// A cover image stored as a video stream is not the video.
fn attached_picture(stream: &Value) -> bool {
    stream
        .get("disposition")
        .and_then(|d| d.get("attached_pic"))
        .and_then(Value::as_i64)
        == Some(1)
}

/// ffprobe writes the duration as a decimal string of seconds, or `N/A`. Absent, null or `N/A`
/// is None. A value of another type, non-numeric, negative, NaN or infinite is `corrupt`; one
/// beyond `u32::MAX` milliseconds saturates, so the check answers `too_long`.
fn duration_ms(value: Option<&Value>) -> Result<Option<u32>, Fail> {
    let text = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(s)) if s == "N/A" => return Ok(None),
        Some(v) => v
            .as_str()
            .ok_or_else(|| corrupt("duration is not a string"))?,
    };
    let seconds: f64 = text
        .trim()
        .parse()
        .map_err(|_| corrupt(format!("duration {text:?} is not a number")))?;
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(corrupt(format!("duration {text:?} is out of range")));
    }
    Ok(Some(seconds_to_ms(seconds)))
}

/// Seconds, finite and not negative, in milliseconds, saturating at `u32::MAX`.
fn seconds_to_ms(seconds: f64) -> u32 {
    let ms = (seconds * 1000.0).round();
    if ms >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        ms as u32
    }
}

/// A positive integer; larger than `u32::MAX` saturates, so the check answers `too_large`.
fn dimension(stream: &Value, key: &str) -> Result<u32, Fail> {
    let n = stream
        .get(key)
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
        .ok_or_else(|| {
            corrupt(format!(
                "video stream {key} is missing or not a positive integer"
            ))
        })?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

/// The display rotation in degrees, normalised to 0..360: from the display matrix side data, else
/// from the older `rotate` tag, else 0.
fn rotation(stream: &Value) -> Result<i32, Fail> {
    let side = stream
        .get("side_data_list")
        .and_then(Value::as_array)
        .and_then(|list| list.iter().find_map(|entry| entry.get("rotation")));
    let degrees = match side {
        Some(v) => v
            .as_i64()
            .ok_or_else(|| corrupt("rotation is not an integer"))?,
        None => match stream
            .get("tags")
            .and_then(|t| t.get("rotate"))
            .and_then(Value::as_str)
        {
            Some(text) => text
                .trim()
                .parse::<i64>()
                .map_err(|_| corrupt("rotate tag is not an integer"))?,
            None => 0,
        },
    };
    Ok(i32::try_from(degrees.rem_euclid(360)).unwrap_or(0))
}

/// The size the video is shown at: the stored width times the sample aspect ratio, then swapped
/// by a quarter turn.
pub(crate) fn displayed(probe: &Probe) -> (u32, u32) {
    let (n, d) = probe.sample_aspect;
    let width = u64::from(probe.width) * u64::from(n.max(1)) / u64::from(d.max(1));
    let width = u32::try_from(width).unwrap_or(u32::MAX).max(1);
    if matches!(probe.rotation.rem_euclid(360), 90 | 270) {
        (probe.height, width)
    } else {
        (width, probe.height)
    }
}

/// The only place video limits are checked (section 4.9.4): container, streams, duration, size, a side under 2 px,
/// a frame rate above 120, and vertical for reels. A known duration up to `max_duration_ms` plus
/// `CUT_SLACK_MS` passes, since every run cuts its outputs at `max_duration_ms`; an unknown one
/// passes for the same reason. The size limit holds for the stored and the shown size.
pub fn check(
    probe: &Probe,
    purpose: super::UploadPurpose,
    max_duration_ms: u32,
) -> Result<(), (super::worker::FailCode, String)> {
    if !CONTAINERS.contains(&probe.format_name.as_str()) {
        return Err((
            FailCode::BadContainer,
            format!("container {:?}", probe.format_name),
        ));
    }
    if probe.video_codec.is_empty() {
        return Err((FailCode::NoVideoStream, "no video stream".to_string()));
    }
    if probe.stream_count > MAX_STREAMS {
        return Err((
            FailCode::BadContainer,
            format!("{} streams", probe.stream_count),
        ));
    }
    let longest = max_duration_ms.saturating_add(CUT_SLACK_MS);
    if let Some(ms) = probe.duration_ms
        && ms > longest
    {
        return Err((FailCode::TooLong, format!("{ms} ms over {longest} ms")));
    }
    let (shown_w, shown_h) = displayed(probe);
    if probe.width > MAX_SIDE || probe.height > MAX_SIDE || shown_w > MAX_SIDE || shown_h > MAX_SIDE
    {
        return Err((
            FailCode::TooLarge,
            format!(
                "{}x{} shown at {shown_w}x{shown_h}, over {MAX_SIDE} px",
                probe.width, probe.height
            ),
        ));
    }
    if probe.width < MIN_SIDE || probe.height < MIN_SIDE {
        return Err((
            FailCode::TooSmall,
            format!("{}x{} under {MIN_SIDE} px", probe.width, probe.height),
        ));
    }
    if probe.frame_rate_milli > MAX_FRAME_RATE_MILLI {
        return Err((
            FailCode::FrameRateTooHigh,
            format!(
                "{} frames per second over {}",
                probe.frame_rate_milli / 1000,
                MAX_FRAME_RATE_MILLI / 1000
            ),
        ));
    }
    if purpose == UploadPurpose::ReelVideo {
        let (w, h) = displayed(probe);
        if h <= w {
            return Err((FailCode::NotVertical, format!("shown at {w}x{h}")));
        }
    }
    Ok(())
}

/// Rungs no larger than the source's short side (section 4.9.4). A source whose short side is under 360 px gets one rung
/// named "src" at its own size rounded down to even numbers, 450 kbit/s video, 48 kbit/s audio, profile "main".
///
/// Sizes are those of the displayed picture, since ffmpeg applies the rotation before the filter
/// graph. A source without an audio stream gets `audio_kbps` 0 on every rung, which is how
/// `ffmpeg_args` knows to leave audio out.
pub fn ladder(probe: &Probe) -> Vec<Rung> {
    let (w, h) = displayed(probe);
    let short = w.min(h);
    let horizontal = w > h;
    let audio = |kbps: u32| if probe.audio_index.is_some() { kbps } else { 0 };
    let rungs: Vec<Rung> = LADDER
        .iter()
        .filter(|(_, rung_short, ..)| *rung_short <= short)
        .map(
            |&(name, rung_short, rung_long, video_kbps, audio_kbps, profile)| {
                let (box_w, box_h) = if horizontal {
                    (rung_long, rung_short)
                } else {
                    (rung_short, rung_long)
                };
                let (width, height) = fit(w, h, box_w, box_h);
                Rung {
                    name,
                    width,
                    height,
                    video_kbps,
                    audio_kbps: audio(audio_kbps),
                    profile,
                }
            },
        )
        .collect();
    if !rungs.is_empty() {
        return rungs;
    }
    vec![Rung {
        name: "src",
        width: even_floor(w),
        height: even_floor(h),
        video_kbps: SRC_VIDEO_KBPS,
        audio_kbps: audio(SRC_AUDIO_KBPS),
        profile: "main",
    }]
}

/// H.264 in 4:2:0 needs even sides of at least 2.
fn even_floor(side: u32) -> u32 {
    (side & !1).max(2)
}

/// The largest size inside the box `box_w` x `box_h` and inside the source that keeps the
/// source's aspect ratio: the bounding side is taken exactly, the other is `num / den` rounded to
/// the nearest even number, and both are clamped to the box and to the source, so a rung is never
/// stretched and never larger than the source.
pub(crate) fn fit(w: u32, h: u32, box_w: u32, box_h: u32) -> (u32, u32) {
    let (w64, h64) = (u64::from(w.max(1)), u64::from(h.max(1)));
    let nearest_even =
        |num: u64, den: u64| u32::try_from(2 * ((num + den) / (2 * den))).unwrap_or(u32::MAX);
    let (out_w, out_h) = if u64::from(box_w) * h64 <= u64::from(box_h) * w64 {
        let out_w = box_w.min(w);
        (out_w, nearest_even(h64 * u64::from(out_w), w64))
    } else {
        let out_h = box_h.min(h);
        (nearest_even(w64 * u64::from(out_h), h64), out_h)
    };
    (
        even_floor(out_w.min(box_w).min(w.max(2))),
        even_floor(out_h.min(box_h).min(h.max(2))),
    )
}

/// `dir` and a relative path joined with `/`, which ffmpeg accepts on every platform.
fn under(dir: &Path, rest: &str) -> OsString {
    let mut s = dir.as_os_str().to_os_string();
    s.push("/");
    s.push(rest);
    s
}

fn push_all(args: &mut Vec<OsString>, items: &[&str]) {
    args.extend(items.iter().map(OsString::from));
}

/// The one FFmpeg run of a video (section 4.9.4, whose golden argument list this is): the probe's
/// chosen video stream is split into the rungs and the poster, its chosen audio stream is mapped
/// into every rung, the HLS output is cut at `cut_ms`, and the poster is a second output of the
/// same decode: the first frame at or after 0.5 s, else the first frame (`-update 1` keeps the
/// last of the two frames selected), with square pixels and at most 1,080 px on its long edge.
/// Its select passes at most two frames in all, frame 0 and the first at or after 0.5 s, so the
/// branch scales two frames whatever the clip's length; its scaler and its JPEG encoder run one
/// thread each, since per thread buffers sized for a 4,096 px frame cost memory and two frames
/// gain nothing from threads.
/// Keyframes are forced every 2 s of presentation time with -force_key_frames, so no frame rate is
/// needed. FFmpeg writes no master playlist; the parent writes it from what was made.
pub fn ffmpeg_args(
    input: &Path,
    out_dir: &Path,
    probe: &Probe,
    ladder: &[Rung],
    cut_ms: u32,
    threads: u32,
) -> Vec<OsString> {
    let (keyframe_s, segment_s) = (KEYFRAME_S, SEGMENT_S);
    let audio = probe
        .audio_index
        .filter(|_| ladder.iter().any(|r| r.audio_kbps > 0));
    let n = ladder.len();
    let mut a: Vec<OsString> = Vec::new();
    push_all(
        &mut a,
        &[
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            FORMAT_WHITELIST,
            "-threads",
        ],
    );
    a.push(threads.to_string().into());
    a.push("-i".into());
    a.push(input.as_os_str().to_os_string());

    let labels: String = (0..n).map(|i| format!("[v{i}]")).collect();
    let scales: String = ladder
        .iter()
        .enumerate()
        .map(|(i, r)| format!(";[v{i}]scale={}:{},setsar=1[o{i}]", r.width, r.height))
        .collect();
    let (shown_w, shown_h) = displayed(probe);
    let (poster_w, poster_h) = fit(shown_w, shown_h, POSTER_MAX_SIDE, POSTER_MAX_SIDE);
    a.push("-filter_complex".into());
    a.push(
        format!(
            "[0:{}]split={}{labels}[vp]{scales};[vp]select='eq(n,0)+gte(t,{POSTER_FROM})*eq(selected_n,1)*lt(prev_selected_t,{POSTER_FROM})',scale={poster_w}:{poster_h}:threads=1,setsar=1[p]",
            probe.video_index,
            n + 1
        )
        .into(),
    );
    for i in 0..n {
        a.push("-map".into());
        a.push(format!("[o{i}]").into());
        if let Some(index) = audio {
            a.push("-map".into());
            a.push(format!("0:{index}").into());
        }
    }

    push_all(
        &mut a,
        &[
            "-map_metadata",
            "-1",
            "-map_metadata:s",
            "-1",
            "-map_chapters",
            "-1",
        ],
    );
    push_all(
        &mut a,
        &["-c:v", "libx264", "-pix_fmt", "yuv420p", "-threads"],
    );
    a.push(threads.to_string().into());
    push_all(
        &mut a,
        &[
            "-preset",
            "veryfast",
            "-sc_threshold",
            "0",
            "-force_key_frames",
        ],
    );
    a.push(format!("expr:gte(t,n_forced*{keyframe_s})").into());
    a.push("-fpsmax".into());
    a.push(OUTPUT_FPS_MAX.to_string().into());
    for (i, r) in ladder.iter().enumerate() {
        let kbps = u64::from(r.video_kbps);
        for (option, value) in [
            ("profile", r.profile.to_string()),
            ("b", format!("{kbps}k")),
            ("maxrate", format!("{}k", kbps * 11 / 10)),
            ("bufsize", format!("{}k", kbps * 2)),
        ] {
            a.push(format!("-{option}:v:{i}").into());
            a.push(value.into());
        }
    }
    if audio.is_some() {
        push_all(&mut a, &["-c:a", "aac"]);
        for (i, r) in ladder.iter().enumerate() {
            a.push(format!("-b:a:{i}").into());
            a.push(format!("{}k", r.audio_kbps).into());
        }
        push_all(&mut a, &["-ac", "2"]);
        // Audio never outlasts the video: it is cut where the video's packets end, when that is
        // before the run's own cut.
        if let Some(end) = probe.video_end_ms.filter(|end| *end < cut_ms) {
            a.push("-af".into());
            a.push(format!("atrim=end={}.{:03}", end / 1000, end % 1000).into());
        }
    }

    a.push("-t".into());
    a.push(format!("{}.{:03}", cut_ms / 1000, cut_ms % 1000).into());
    push_all(&mut a, &["-f", "hls", "-hls_time"]);
    a.push(segment_s.to_string().into());
    push_all(
        &mut a,
        &[
            "-hls_playlist_type",
            "vod",
            "-hls_segment_type",
            "fmp4",
            "-hls_flags",
            "independent_segments",
        ],
    );
    push_all(
        &mut a,
        &[
            "-hls_fmp4_init_filename",
            "init.mp4",
            "-hls_segment_filename",
        ],
    );
    a.push(under(out_dir, "%v/seg_%05d.m4s"));
    push_all(&mut a, &["-var_stream_map"]);
    let map: Vec<String> = ladder
        .iter()
        .enumerate()
        .map(|(i, r)| {
            if audio.is_some() {
                format!("v:{i},a:{i},name:{}", r.name)
            } else {
                format!("v:{i},name:{}", r.name)
            }
        })
        .collect();
    a.push(map.join(" ").into());
    a.push(under(out_dir, "%v/index.m3u8"));
    push_all(
        &mut a,
        &[
            "-map",
            "[p]",
            "-map_metadata",
            "-1",
            "-frames:v",
            "2",
            "-update",
            "1",
            "-threads",
            "1",
            "-q:v",
            "3",
        ],
    );
    a.push(under(out_dir, "poster.jpg"));
    a
}

/// `ffprobe -v error -print_format json -show_format -show_streams -protocol_whitelist file <input>`.
pub(crate) fn ffprobe_args(input: &Path) -> Vec<OsString> {
    let mut a = Vec::new();
    push_all(
        &mut a,
        &[
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            FORMAT_WHITELIST,
        ],
    );
    a.push(input.as_os_str().to_os_string());
    a
}

fn input_dir(input: &Path) -> Result<PathBuf, Fail> {
    input
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| internal("input has no directory".to_string()))
}

/// ffprobe's own empty write folder: `probe` beside the job's `in`.
pub(crate) fn probe_dir(input: &Path) -> Result<PathBuf, Fail> {
    input_dir(input)?
        .parent()
        .map(|job| job.join(PROBE_DIR))
        .ok_or_else(|| internal("input has no job folder".to_string()))
}

/// The number of threads FFmpeg is told to use: at most 4, at most the cores.
pub(crate) fn ffmpeg_threads() -> u32 {
    let cores = std::thread::available_parallelism()
        .map_or(1, |n| u32::try_from(n.get()).unwrap_or(u32::MAX));
    cores.clamp(1, MAX_FFMPEG_THREADS)
}

fn log_denied(cfg: &sn_core::MediaConfig) -> bool {
    sandbox::log_denied_wanted(
        cfg.allow_weak_sandbox,
        std::env::var_os(sandbox::LOG_DENIED_ENV).as_deref(),
    )
}

/// ffprobe reads the job's `in` and may write only its own empty folder (`probe`).
pub(crate) fn ffprobe_spec(
    cfg: &sn_core::MediaConfig,
    input: &Path,
    program: &Path,
) -> Result<SandboxSpec, Fail> {
    Ok(SandboxSpec {
        read_dirs: vec![input_dir(input)?],
        write_dir: probe_dir(input)?,
        exec: program.to_path_buf(),
        memory_bytes: PROBE_MEMORY_BYTES,
        cpu_seconds: PROBE_CPU_SECONDS,
        file_bytes: PROBE_FILE_BYTES,
        open_files: PROBE_OPEN_FILES,
        no_new_processes: false,
        allow_weak: cfg.allow_weak_sandbox,
        log_denied: log_denied(cfg),
    })
}

/// FFmpeg reads `in`, writes `out`; no file it writes may exceed the largest video upload, and
/// its CPU limit is its thread count times the wall timeout.
pub(crate) fn ffmpeg_spec(
    cfg: &sn_core::MediaConfig,
    input: &Path,
    out_dir: &Path,
    program: &Path,
    threads: u32,
) -> Result<SandboxSpec, Fail> {
    Ok(SandboxSpec {
        read_dirs: vec![input_dir(input)?],
        write_dir: out_dir.to_path_buf(),
        exec: program.to_path_buf(),
        memory_bytes: TRANSCODE_MEMORY_BYTES,
        cpu_seconds: u64::from(threads) * TRANSCODE_WALL_TIMEOUT.as_secs(),
        file_bytes: cfg.max_video_bytes,
        open_files: TRANSCODE_OPEN_FILES,
        no_new_processes: false,
        allow_weak: cfg.allow_weak_sandbox,
        log_denied: log_denied(cfg),
    })
}

/// ffprobe's JSON for the upload, then a scan of every video stream's packets (`packet_args`,
/// bounded like the probe). The chosen video stream is the one without the attached picture mark
/// whose packets last longest, the first of equal ones: a cover stored as a plain track lasts a
/// frame or two, and Matroska reports no frame count to tell it by. When the container and the
/// chosen stream give no duration, its packets give the length (`packet_duration_ms`). The frame
/// rate is the larger of the average ffprobe reads from the header and the rate the packets show
/// over the part the run encodes (`packet_peak_rate_milli`), so neither a header nor a slow start
/// hides a high rate. What the scan cannot tell stays unknown: an unknown length is bounded by the
/// run's cut.
pub async fn probe(
    cfg: &sn_core::MediaConfig,
    input: &std::path::Path,
) -> Result<Probe, (super::worker::FailCode, String)> {
    let json = run_ffprobe(cfg, input, ffprobe_args(input)).await?;
    if parse_ffprobe_json(&json)?.video_codec.is_empty() {
        return parse_ffprobe_json(&json);
    }
    let scan = run_ffprobe(cfg, input, packet_args(input)).await?;
    let mut probe = parse_choosing(&json, &|index| {
        packet_duration_ms(packets_of(&scan, index).as_bytes())
    })?;
    let own = packets_of(&scan, probe.video_index);
    if probe.duration_ms.is_none() {
        probe.duration_ms = packet_duration_ms(own.as_bytes());
    }
    // FFmpeg counts time from the file's start, the earliest of its streams.
    let start = serde_json::from_slice::<Value>(&json)
        .ok()
        .and_then(|v| {
            v.get("format")?
                .get("start_time")?
                .as_str()?
                .parse::<f64>()
                .ok()
        })
        .filter(|s| s.is_finite())
        .unwrap_or(0.0);
    probe.video_end_ms =
        packet_end_s(own.as_bytes()).map(|end| seconds_to_ms((end - start).max(0.0)));
    let encoded_until = start + f64::from(cfg.max_video_duration_ms) / 1000.0;
    let measured = packet_peak_rate_milli(own.as_bytes(), encoded_until)
        .unwrap_or(0)
        .saturating_sub(RATE_SLACK_MILLI);
    probe.frame_rate_milli = probe.frame_rate_milli.max(measured);
    Ok(probe)
}

/// The end of the scanned packets: the latest time plus length, in seconds; None without one.
pub(crate) fn packet_end_s(csv: &[u8]) -> Option<f64> {
    String::from_utf8_lossy(csv)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(',');
            let pts = fields.next()?.trim().parse::<f64>().ok()?;
            let length = fields
                .next()
                .and_then(|f| f.trim().parse::<f64>().ok())
                .filter(|d| d.is_finite() && *d >= 0.0)
                .unwrap_or(0.0);
            Some(pts + length).filter(|end| end.is_finite())
        })
        .reduce(f64::max)
}

/// The scan's lines of stream `index`, each as `pts_time,duration_time`.
pub(crate) fn packets_of(scan: &[u8], index: u32) -> String {
    let prefix = format!("{index},");
    String::from_utf8_lossy(scan)
        .lines()
        .filter_map(|line| line.strip_prefix(&prefix))
        .fold(String::new(), |mut out, line| {
            out.push_str(line);
            out.push('\n');
            out
        })
}

/// One sandboxed ffprobe run with `args`; its standard output.
async fn run_ffprobe(
    cfg: &sn_core::MediaConfig,
    input: &Path,
    args: Vec<OsString>,
) -> Result<Vec<u8>, Fail> {
    check_input_path(input).map_err(internal)?;
    let program = resolve_program(&cfg.ffprobe)
        .ok_or_else(|| internal(format!("{} not found", cfg.ffprobe.display())))?;
    let spec = ffprobe_spec(cfg, input, &program)?;
    std::fs::create_dir_all(&spec.write_dir)
        .map_err(|e| internal(format!("create probe folder: {e}")))?;
    let prepared = sandbox::prepare(&spec).map_err(internal)?;
    let mut cmd = sandbox::command(&prepared, &program);
    cmd.args(args);
    let output = run_child(
        cmd,
        &[],
        PROBE_WALL_TIMEOUT,
        MAX_PROBE_JSON_BYTES,
        FailCode::BadContainer,
        Some((spec.write_dir.clone(), PROBE_QUOTA)),
    )
    .await?;
    if !output.status.success() {
        return Err(failed("ffprobe", &output));
    }
    Ok(output.stdout)
}

/// The packet scan of the video streams: each packet's stream, time and length, as CSV, over the
/// first 62 s only, so it reads no more than the run would decode.
pub(crate) fn packet_args(input: &Path) -> Vec<OsString> {
    let mut a = Vec::new();
    push_all(
        &mut a,
        &[
            "-v",
            "error",
            "-select_streams",
            "v",
            "-show_entries",
            "packet=stream_index,pts_time,duration_time",
            "-of",
            "csv=p=0",
            "-read_intervals",
            PACKET_SCAN_INTERVAL,
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            FORMAT_WHITELIST,
        ],
    );
    a.push(input.as_os_str().to_os_string());
    a
}

/// The span of the scanned packets, from the first packet's time to the end of the last, in
/// milliseconds; None when no line has a time. A packet without a length counts as ending at its
/// time.
pub(crate) fn packet_duration_ms(csv: &[u8]) -> Option<u32> {
    let text = String::from_utf8_lossy(csv);
    let mut first = f64::INFINITY;
    let mut end = f64::NEG_INFINITY;
    for line in text.lines() {
        let mut fields = line.split(',');
        let Some(pts) = fields
            .next()
            .and_then(|f| f.trim().parse::<f64>().ok())
            .filter(|t| t.is_finite())
        else {
            continue;
        };
        let length = fields
            .next()
            .and_then(|f| f.trim().parse::<f64>().ok())
            .filter(|d| d.is_finite() && *d >= 0.0)
            .unwrap_or(0.0);
        first = first.min(pts);
        end = end.max(pts + length);
    }
    (end >= first).then(|| seconds_to_ms(end - first))
}

/// The packets' times of the scan, finite, in the order read.
fn packet_times(csv: &[u8]) -> Vec<f64> {
    String::from_utf8_lossy(csv)
        .lines()
        .filter_map(|line| line.split(',').next()?.trim().parse::<f64>().ok())
        .filter(|t| t.is_finite())
        .collect()
}

/// The frame rate the packets show, in thousandths: the most packets any `RATE_WINDOW_S` window
/// holds, less one, among those timed before `until` (the run's cut), so a burst anywhere in the
/// encoded part counts. None with fewer than two such packets. The scan it reads is bounded by
/// `PACKET_SCAN_INTERVAL`, the probe's output cap and its wall time.
pub(crate) fn packet_peak_rate_milli(csv: &[u8], until: f64) -> Option<u32> {
    let mut times: Vec<f64> = packet_times(csv)
        .into_iter()
        .filter(|t| *t < until)
        .collect();
    if times.len() < 2 {
        return None;
    }
    times.sort_by(f64::total_cmp);
    let mut most = 0usize;
    let mut end = 0usize;
    for (start, t) in times.iter().enumerate() {
        while times.get(end).is_some_and(|e| *e <= t + RATE_WINDOW_S) {
            end += 1;
        }
        most = most.max(end - start);
    }
    Some(
        u32::try_from(most.saturating_sub(1))
            .unwrap_or(u32::MAX)
            .saturating_mul(1000),
    )
}

pub async fn transcode(
    cfg: &sn_core::MediaConfig,
    input: &std::path::Path,
    out_dir: &std::path::Path,
    probe: &Probe,
    ladder: &[Rung],
) -> Result<(), (super::worker::FailCode, String)> {
    transcode_within(cfg, input, out_dir, probe, ladder, TRANSCODE_WALL_TIMEOUT).await
}

/// `transcode` with `wall` in place of the 15 minutes; the CPU limit stays that of the 15
/// minutes. Every output is cut at `cfg.max_video_duration_ms`.
pub(crate) async fn transcode_within(
    cfg: &sn_core::MediaConfig,
    input: &Path,
    out_dir: &Path,
    probe: &Probe,
    ladder: &[Rung],
    wall: Duration,
) -> Result<(), Fail> {
    if ladder.is_empty() {
        return Err(internal("empty ladder".to_string()));
    }
    check_job_paths(input, out_dir).map_err(internal)?;
    let program = resolve_program(&cfg.ffmpeg)
        .ok_or_else(|| internal(format!("{} not found", cfg.ffmpeg.display())))?;
    let threads = ffmpeg_threads();
    let prepared = sandbox::prepare(&ffmpeg_spec(cfg, input, out_dir, &program, threads)?)
        .map_err(internal)?;
    let quota = Quota {
        max_files: quota_files(cfg.max_video_duration_ms),
        max_bytes: cfg.max_video_bytes,
        dirs: RUNG_DIRS,
    };
    let deadline = tokio::time::Instant::now() + wall;
    let mut cmd = sandbox::command(&prepared, &program);
    cmd.args(ffmpeg_args(
        input,
        out_dir,
        probe,
        ladder,
        cfg.max_video_duration_ms,
        threads,
    ));
    let output = run_child(
        cmd,
        &[],
        wall,
        MAX_FFMPEG_STDOUT_BYTES,
        FailCode::Internal,
        Some((out_dir.to_path_buf(), quota)),
    )
    .await?;
    if !output.status.success() {
        return Err(failed("ffmpeg", &output));
    }
    let (out, rungs) = (out_dir.to_path_buf(), ladder.to_vec());
    blocking(deadline, move || ensure_outputs(&out, &rungs)).await
}

/// The parent's checks after FFmpeg has exited, every access through
/// `sandbox::open_child_output_capped`: each rung folder is a real directory (checked component by
/// component, so the later upload step reads through no planted link either), and the poster is a
/// regular file with one name. A run that exited cleanly without a poster decoded no frame of the
/// chosen stream: `corrupt`, final.
pub(crate) fn ensure_outputs(out_dir: &Path, ladder: &[Rung]) -> Result<(), Fail> {
    let refused = |what: &str, e: String| internal(format!("child output refused: {what}: {e}"));
    for rung in ladder {
        sandbox::check_child_dir(&out_dir.join(rung.name)).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                corrupt(format!("FFmpeg made no {} rung", rung.name))
            } else {
                refused(rung.name, e.to_string())
            }
        })?;
    }
    sandbox::open_child_output_capped(out_dir, Path::new("poster.jpg"), MAX_POSTER_BYTES).map_err(
        |e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                corrupt("FFmpeg decoded no frame for the poster".to_string())
            } else {
                refused("poster.jpg", e.to_string())
            }
        },
    )?;
    Ok(())
}

/// The input of a probe: absolute and normal, a file directly inside a folder `in`.
pub(crate) fn check_input_path(input: &Path) -> Result<(), String> {
    let job = input
        .parent()
        .filter(|d| d.file_name() == Some(std::ffi::OsStr::new("in")))
        .and_then(Path::parent)
        .ok_or_else(|| format!("{} is not work/<job>/in/<file>", input.display()))?;
    check_job_paths(input, &job.join("out"))
}

/// A failed ffprobe or ffmpeg run. On Linux, exit code 125 is the launcher refusing to run the
/// program (it could not confine itself, or only weaker than allowed), and `SIGSYS` is the killing
/// filter: both `internal`. Another signal is `killed`. Otherwise the stderr decides
/// (`classify_stderr`).
fn failed(what: &str, output: &ChildOutput) -> Fail {
    let (code, detail) = no_reply(what, output);
    if cfg!(target_os = "linux") && output.status.code() == Some(sandbox::EXIT_CONFINE_FAILED) {
        return internal(format!("sandbox refused to run {what}: {detail}"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if output.status.signal() == Some(SIGSYS) {
            return internal(format!("{what} killed by the seccomp filter: {detail}"));
        }
    }
    if code == FailCode::Killed {
        return (code, detail);
    }
    (
        classify_stderr(&String::from_utf8_lossy(&output.stderr)),
        detail,
    )
}

/// The fail code of an FFmpeg run that exited with an error, from its stderr: the demuxer
/// whitelist's refusal is `bad_container`; a call refused by the filter (`EPERM`, `ENOSYS`) is
/// `internal`; a recognised decode error (`CORRUPT_PATTERNS`) is `corrupt`; anything else is
/// `internal`, retried.
pub(crate) fn classify_stderr(stderr: &str) -> FailCode {
    if stderr.contains(WHITELIST_PATTERN) {
        FailCode::BadContainer
    } else if FILTER_PATTERNS.iter().any(|p| stderr.contains(p)) {
        FailCode::Internal
    } else if CORRUPT_PATTERNS.iter().any(|p| stderr.contains(p)) {
        FailCode::Corrupt
    } else {
        FailCode::Internal
    }
}

/// A program path as configured: one with a directory part is used as is; a bare name is looked
/// up on PATH (with `.exe` on Windows), because children run with an empty environment.
pub(crate) fn resolve_program(program: &Path) -> Option<PathBuf> {
    if program.components().count() > 1 || program.is_absolute() {
        return program.is_file().then(|| program.to_path_buf());
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|dir| {
        let candidate = dir.join(program);
        if candidate.is_file() {
            return Some(candidate);
        }
        let exe = candidate.with_extension("exe");
        (cfg!(windows) && exe.is_file()).then_some(exe)
    })
}

/// Test helper: Some((ffmpeg, ffprobe)) when both are on PATH; else prints "SKIPPED <test>: ffmpeg not on PATH"
/// and returns None, unless SN_REQUIRE_FFMPEG=1, then panics.
#[allow(
    clippy::panic,
    reason = "a test helper: SN_REQUIRE_FFMPEG=1 turns a skip into a failure"
)]
pub fn ffmpeg_or_skip(test_path: &str) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    if let (Some(ffmpeg), Some(ffprobe)) = (
        resolve_program(Path::new("ffmpeg")),
        resolve_program(Path::new("ffprobe")),
    ) {
        return Some((ffmpeg, ffprobe));
    }
    if std::env::var_os("SN_REQUIRE_FFMPEG").is_some_and(|v| v == "1") {
        panic!("{test_path}: ffmpeg not on PATH and SN_REQUIRE_FFMPEG=1");
    }
    println!("SKIPPED {test_path}: ffmpeg not on PATH");
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[OsString]) -> Vec<&str> {
        args.iter().map(|a| a.to_str().unwrap()).collect()
    }

    #[test]
    fn ffprobe_args_golden() {
        assert_eq!(
            strings(&ffprobe_args(Path::new("/w/in/input"))),
            [
                "-v",
                "error",
                "-print_format",
                "json",
                "-show_format",
                "-show_streams",
                "-protocol_whitelist",
                "file",
                "-format_whitelist",
                "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm",
                "/w/in/input"
            ]
        );
    }

    #[test]
    fn fit_keeps_aspect_inside_the_box() {
        assert_eq!(fit(1920, 1080, 854, 480), (854, 480));
        assert_eq!(fit(1080, 1920, 480, 854), (480, 854));
        assert_eq!(fit(1080, 1080, 720, 1280), (720, 720));
        assert_eq!(fit(500, 300, 1280, 720), (500, 300), "never upscaled");
        assert_eq!(fit(3, 3, 1280, 720), (2, 2));
        assert_eq!(fit(u32::MAX, 1, 1280, 720), (1280, 2));
    }

    /// The video is the unmarked video stream whose packets last longest, the first on a tie, and
    /// with no length known for any, the first unmarked one: a marked cover listed first is
    /// skipped either way, and a two packet cover track loses to the longer video.
    #[test]
    fn longest_unmarked_stream_chosen() {
        let json = br#"{"format":{"format_name":"matroska,webm"},"streams":[
            {"index":0,"codec_type":"video","codec_name":"mjpeg","width":400,"height":400,
             "disposition":{"attached_pic":1}},
            {"index":1,"codec_type":"video","codec_name":"mjpeg","width":400,"height":400},
            {"index":2,"codec_type":"video","codec_name":"h264","width":720,"height":1280,
             "avg_frame_rate":"30/1","disposition":{"attached_pic":0}}]}"#;
        let p = parse_choosing(json, &|_| None).unwrap();
        assert_eq!((p.video_index, p.width, p.height), (1, 400, 400));
        let lengths = |index: u32| match index {
            0 => Some(90_000),
            1 => Some(2_000),
            _ => Some(6_000),
        };
        let p = parse_choosing(json, &lengths).unwrap();
        assert_eq!((p.video_index, p.width, p.height), (2, 720, 1280));
        let p = parse_choosing(json, &|index| (index > 0).then_some(6_000)).unwrap();
        assert_eq!(p.video_index, 1, "the first of two equal lengths");
        let marked_only = br#"{"format":{"format_name":"matroska,webm"},"streams":[
            {"index":0,"codec_type":"video","codec_name":"mjpeg","width":400,"height":400,
             "disposition":{"attached_pic":1}},
            {"index":1,"codec_type":"video","codec_name":"h264","width":720,"height":1280}]}"#;
        let p = parse_choosing(marked_only, &|_| None).unwrap();
        assert_eq!(p.video_index, 1);
    }

    /// The rate is the most packets any one second holds, less one, over the part the run
    /// encodes: six packets in ten seconds and then a thousand a second is a thousand, an honest
    /// 120 with millisecond times is 120, and packets past `until` do not count.
    #[test]
    fn peak_rate_over_one_second_windows() {
        let mut slow_start: String = (0..6)
            .map(|n| format!("{:.1},N/A\n", f64::from(n) * 1.8))
            .collect();
        slow_start
            .extend((0..2_000).map(|n| format!("{:.3},0.001\n", 10.0 + f64::from(n) / 1000.0)));
        assert_eq!(
            packet_peak_rate_milli(slow_start.as_bytes(), 60.0),
            Some(1_000_000)
        );
        assert_eq!(packet_peak_rate_milli(slow_start.as_bytes(), 10.0), Some(0));
        let honest: String = (0..1_200)
            .map(|n| {
                format!(
                    "{:.3},N/A\n",
                    (f64::from(n) * 1000.0 / 120.0).round() / 1000.0
                )
            })
            .collect();
        assert_eq!(
            packet_peak_rate_milli(honest.as_bytes(), 60.0),
            Some(120_000)
        );
        let jittered: String = [1u32, 0, 2, 3, 4, 5, 6, 7, 8, 9]
            .iter()
            .map(|n| format!("{:.3},N/A\n", f64::from(*n) / 30.0 + 0.004))
            .collect();
        assert_eq!(
            packet_peak_rate_milli(jittered.as_bytes(), 60.0),
            Some(9_000)
        );
        assert_eq!(packet_peak_rate_milli(b"0.5,N/A\n", 60.0), None);
        assert_eq!(
            packet_peak_rate_milli(b"0.5,N/A\n0.5,N/A\n", 60.0),
            Some(1_000)
        );
        assert_eq!(packet_peak_rate_milli(b"", 60.0), None);
    }

    /// The packet scan's span: from the first packet's time to the end of the last, lines
    /// without a time skipped, nothing parsed is None.
    #[test]
    fn packet_span() {
        assert_eq!(
            packet_duration_ms(b"0.000000,0.033000\n0.033000,0.033000\n4.949000,0.001000\n"),
            Some(4_950)
        );
        assert_eq!(
            packet_duration_ms(b"1.500000,N/A\nN/A,0.1\n61.974000,0.020000\n"),
            Some(60_494)
        );
        assert_eq!(packet_duration_ms(b""), None);
        assert_eq!(packet_duration_ms(b"N/A,N/A\ninf,1\n"), None);
        assert_eq!(packet_end_s(b"9.9,0.1\n0.0,0.033\n5.0,N/A\n"), Some(10.0));
        assert_eq!(packet_end_s(b"12.5,N/A\n"), Some(12.5));
        assert_eq!(packet_end_s(b"N/A,1\n"), None);
        let scan = b"0,0.000000,0.040000\n1,0.000000,0.033000\n1,0.033000,0.033000\n10,9.0,N/A\n";
        assert_eq!(packets_of(scan, 0), "0.000000,0.040000\n");
        assert_eq!(
            packets_of(scan, 1),
            "0.000000,0.033000\n0.033000,0.033000\n"
        );
        assert_eq!(packets_of(scan, 10), "9.0,N/A\n");
        assert_eq!(packets_of(scan, 2), "");
        assert_eq!(
            strings(&packet_args(Path::new("/w/in/input"))),
            [
                "-v",
                "error",
                "-select_streams",
                "v",
                "-show_entries",
                "packet=stream_index,pts_time,duration_time",
                "-of",
                "csv=p=0",
                "-read_intervals",
                "%+62",
                "-protocol_whitelist",
                "file",
                "-format_whitelist",
                "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm",
                "/w/in/input"
            ]
        );
    }

    #[test]
    fn video_spec_limits() {
        let p = ffprobe_spec(
            &crate_cfg(),
            Path::new("/w/in/input"),
            Path::new("/usr/bin/ffprobe"),
        )
        .unwrap();
        assert_eq!(p.read_dirs, vec![PathBuf::from("/w/in")]);
        assert_eq!(
            p.write_dir,
            PathBuf::from("/w/probe"),
            "an empty folder of its own, not in"
        );
        assert_eq!(
            (
                p.memory_bytes,
                p.cpu_seconds,
                p.open_files,
                p.no_new_processes
            ),
            (1 << 30, 35, 64, false)
        );
        assert_eq!(PROBE_WALL_TIMEOUT, Duration::from_secs(30));
        let cfg_bytes = 536_870_912;
        let mut cfg = crate_cfg();
        cfg.max_video_bytes = cfg_bytes;
        let f = ffmpeg_spec(
            &cfg,
            Path::new("/w/in/input"),
            Path::new("/w/out"),
            Path::new("/usr/bin/ffmpeg"),
            4,
        )
        .unwrap();
        assert_eq!(
            (f.read_dirs.clone(), f.write_dir.clone()),
            (vec![PathBuf::from("/w/in")], PathBuf::from("/w/out"))
        );
        assert_eq!(
            (
                f.memory_bytes,
                f.cpu_seconds,
                f.file_bytes,
                f.no_new_processes
            ),
            (2 << 30, 3600, cfg_bytes, false)
        );
        assert_eq!(TRANSCODE_WALL_TIMEOUT, Duration::from_secs(900));
    }

    /// The resource limits each confined program gets (DESIGN 4.9.3, 4.9.4 and the accepted
    /// choices), as `confine_self` applies them.
    #[test]
    fn limit_table_per_program() {
        use crate::sandbox::{Limit::*, rlimits};
        let mut cfg = crate_cfg();
        cfg.max_video_bytes = 536_870_912;
        cfg.worker_memory_limit_bytes = 536_870_912;
        cfg.worker_cpu_seconds = 20;
        let req = crate::worker::ImageRequest {
            input: PathBuf::from("/w/in/input"),
            out_dir: PathBuf::from("/w/out"),
            max_pixels: 1,
            max_input_bytes: 1,
            widths: vec![1080],
            jpeg_quality: 82,
            max_memory_bytes: 512 << 20,
        };
        let image = crate::worker::image_spec(&cfg, &req, Path::new("/usr/bin/snd")).unwrap();
        assert_eq!(
            rlimits(&image),
            [
                (AddressSpace, 512 << 20),
                (CpuSeconds, 35),
                (FileSize, 64 << 20),
                (OpenFiles, 32),
                (CoreDump, 0),
                (Processes, 0)
            ]
        );
        let probe = ffprobe_spec(
            &cfg,
            Path::new("/w/in/input"),
            Path::new("/usr/bin/ffprobe"),
        )
        .unwrap();
        assert_eq!(
            rlimits(&probe),
            [
                (AddressSpace, 1 << 30),
                (CpuSeconds, 35),
                (FileSize, 1 << 20),
                (OpenFiles, 64),
                (CoreDump, 0)
            ]
        );
        let ffmpeg = ffmpeg_spec(
            &cfg,
            Path::new("/w/in/input"),
            Path::new("/w/out"),
            Path::new("/usr/bin/ffmpeg"),
            4,
        )
        .unwrap();
        assert_eq!(
            rlimits(&ffmpeg),
            [
                (AddressSpace, 2 << 30),
                (CpuSeconds, 3600),
                (FileSize, 536_870_912),
                (OpenFiles, 64),
                (CoreDump, 0)
            ]
        );
    }

    fn crate_cfg() -> sn_core::MediaConfig {
        sn_core::MediaConfig {
            video_enabled: true,
            ffmpeg: PathBuf::from("ffmpeg"),
            ffprobe: PathBuf::from("ffprobe"),
            max_image_bytes: 0,
            max_video_bytes: 0,
            max_attachment_bytes: 0,
            max_archive_bytes: 0,
            max_video_duration_ms: 60_000,
            max_image_pixels: 0,
            image_widths: Vec::new(),
            jpeg_quality: 82,
            image_workers: 1,
            video_workers: 1,
            worker_memory_limit_bytes: 0,
            worker_cpu_seconds: 0,
            av1_enabled: false,
            quota_daily_bytes: 0,
            quota_total_bytes: 0,
            max_open_media_per_user: 0,
            max_open_uploads_per_user: 0,
            upload_idle_timeout_ms: 0,
            upload_idle_expiry_minutes: 60,
            max_running_media_jobs_per_user: 0,
            allow_weak_sandbox: true,
            min_free_disk_percent: 5,
        }
    }

    #[test]
    fn bare_names_resolve_on_path_and_missing_ones_do_not() {
        assert_eq!(
            resolve_program(Path::new("no-such-program-for-sn-media")),
            None
        );
        let exe = std::env::current_exe().unwrap();
        assert_eq!(resolve_program(&exe), Some(exe));
    }

    #[test]
    fn ffmpeg_threads_at_most_four() {
        let t = ffmpeg_threads();
        assert!((1..=4).contains(&t));
    }

    fn rungs() -> Vec<Rung> {
        vec![Rung {
            name: "src",
            width: 240,
            height: 426,
            video_kbps: 450,
            audio_kbps: 0,
            profile: "main",
        }]
    }

    fn out_without_poster(label: &str) -> crate::scratch::TempDir {
        let dir = crate::scratch::TempDir::new(&format!("outputs-{label}"));
        std::fs::create_dir(dir.join("src")).unwrap();
        dir
    }

    fn out_with_poster(label: &str) -> crate::scratch::TempDir {
        let dir = out_without_poster(label);
        std::fs::write(dir.join("poster.jpg"), b"jpeg").unwrap();
        dir
    }

    /// H2: names the child planted never redirect the parent. The poster is the one file the
    /// parent opens here. A directory, a 100 MiB file and a
    /// junction (Windows) or symlink to a sentinel, a FIFO and a second hard link (unix) are
    /// refused, and the sentinel is untouched.
    #[test]
    fn planted_poster_refused() {
        let sentinel_dir = crate::scratch::TempDir::new("sentinel");
        let sentinel = sentinel_dir.join("sentinel.txt");
        std::fs::write(&sentinel, b"sentinel").unwrap();

        let out = out_without_poster("dir");
        std::fs::create_dir(out.join("poster.jpg")).unwrap();
        assert!(
            ensure_outputs(&out, &rungs())
                .unwrap_err()
                .1
                .contains("not a regular file")
        );

        let out = out_without_poster("big");
        std::fs::File::create(out.join("poster.jpg"))
            .unwrap()
            .set_len(100 << 20)
            .unwrap();
        assert!(
            ensure_outputs(&out, &rungs())
                .unwrap_err()
                .1
                .contains("bytes, over")
        );

        #[cfg(windows)]
        {
            let out = out_without_poster("junction");
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(out.join("poster.jpg"))
                .arg(&sentinel_dir)
                .output()
                .unwrap();
            assert!(made.status.success(), "mklink /J failed");
            assert!(ensure_outputs(&out, &rungs()).is_err());
            let out = out_without_poster("symlink");
            match std::os::windows::fs::symlink_file(&sentinel, out.join("poster.jpg")) {
                Ok(()) => assert!(ensure_outputs(&out, &rungs()).is_err()),
                Err(e) => println!(
                    "UNCOVERED SUBCASE (Windows file symlink, needs the symbolic link privilege): {e}"
                ),
            }
        }
        #[cfg(unix)]
        {
            let out = out_without_poster("symlink");
            std::os::unix::fs::symlink(&sentinel, out.join("poster.jpg")).unwrap();
            assert!(
                ensure_outputs(&out, &rungs())
                    .unwrap_err()
                    .1
                    .contains("not a regular file")
            );

            let out = out_without_poster("fifo");
            let made = std::process::Command::new("mkfifo")
                .arg(out.join("poster.jpg"))
                .status()
                .unwrap();
            assert!(made.success());
            assert!(
                ensure_outputs(&out, &rungs())
                    .unwrap_err()
                    .1
                    .contains("not a regular file")
            );

            let out = out_without_poster("links");
            std::fs::write(out.join("poster.jpg"), "#EXTM3U\n").unwrap();
            std::fs::hard_link(out.join("poster.jpg"), sentinel_dir.join("second-name")).unwrap();
            assert!(
                ensure_outputs(&out, &rungs())
                    .unwrap_err()
                    .1
                    .contains("2 names")
            );
        }
        assert_eq!(
            std::fs::read(&sentinel).unwrap(),
            b"sentinel",
            "the sentinel is untouched"
        );
    }

    /// THREAT-MODEL section 9 names this test: a planted master playlist is ignored, which is
    /// safe. FFmpeg writes no master and the parent writes its own from what it staged
    /// (`stage_outputs`), so it never opens a master of the child's. A name planted where a master goes, as a
    /// directory, a 100 MiB file or a link to a sentinel, changes no answer of `ensure_outputs`
    /// and the sentinel is untouched.
    #[test]
    fn a_planted_master_is_never_opened() {
        let sentinel_dir = crate::scratch::TempDir::new("master-sentinel");
        let sentinel = sentinel_dir.join("sentinel.txt");
        std::fs::write(&sentinel, b"sentinel").unwrap();
        for (label, plant) in [("dir", 0), ("big", 1), ("link", 2)] {
            let out = out_with_poster(&format!("master-{label}"));
            let master = out.join("master.m3u8");
            match plant {
                0 => std::fs::create_dir(&master).unwrap(),
                1 => std::fs::File::create(&master)
                    .unwrap()
                    .set_len(100 << 20)
                    .unwrap(),
                _ => {
                    #[cfg(windows)]
                    let made = std::process::Command::new("cmd")
                        .args(["/C", "mklink", "/J"])
                        .arg(&master)
                        .arg(&sentinel_dir)
                        .output()
                        .unwrap()
                        .status
                        .success();
                    #[cfg(unix)]
                    let made = std::os::unix::fs::symlink(&sentinel, &master).is_ok();
                    assert!(made, "the link was not made");
                }
            }
            assert_eq!(
                ensure_outputs(&out, &rungs()),
                Ok(()),
                "a planted master ({label}) is not looked at"
            );
        }
        assert_eq!(
            std::fs::read(&sentinel).unwrap(),
            b"sentinel",
            "the sentinel is untouched"
        );
    }

    /// A clean exit without a poster decoded no frame of the chosen stream: `corrupt`, final, so
    /// the job fails once rather than retrying a fault that repeats.
    #[test]
    fn missing_poster_is_corrupt() {
        let out = out_without_poster("no-poster");
        let (code, detail) = ensure_outputs(&out, &rungs()).unwrap_err();
        assert_eq!(code, FailCode::Corrupt, "{detail}");
        assert!(detail.contains("poster"), "{detail}");
        let out = out_with_poster("no-rung");
        std::fs::remove_dir(out.join("src")).unwrap();
        assert_eq!(
            ensure_outputs(&out, &rungs()).unwrap_err().0,
            FailCode::Corrupt
        );
    }

    #[test]
    fn stderr_classified() {
        let cases = [
            (
                "[avi @ 0x1] Format not on whitelist 'mov,mp4'",
                FailCode::BadContainer,
            ),
            (
                "input: Invalid data found when processing input",
                FailCode::Corrupt,
            ),
            ("[mov,mp4 @ 0x1] moov atom not found", FailCode::Corrupt),
            (
                "Error opening input file: Operation not permitted",
                FailCode::Internal,
            ),
            (
                "pthread_create: Function not implemented",
                FailCode::Internal,
            ),
            (
                "Invalid data found when processing input: Operation not permitted",
                FailCode::Internal,
            ),
            ("Conversion failed!", FailCode::Internal),
            ("", FailCode::Internal),
        ];
        for (stderr, code) in cases {
            assert_eq!(classify_stderr(stderr), code, "{stderr}");
        }
    }

    #[test]
    fn probe_input_path_checked() {
        let root = if cfg!(windows) { "C:\\w\\9" } else { "/w/9" };
        let sep = std::path::MAIN_SEPARATOR;
        assert!(check_input_path(Path::new(&format!("{root}{sep}in{sep}input"))).is_ok());
        assert!(check_input_path(Path::new(&format!("{root}{sep}input"))).is_err());
        assert!(check_input_path(Path::new("in/input")).is_err());
    }

    /// A rung folder replaced by a link or junction is refused before anything under it is read.
    #[test]
    fn planted_rung_folder_refused() {
        let out = out_with_poster("rung-link");
        std::fs::remove_dir(out.join("src")).unwrap();
        let elsewhere = crate::scratch::TempDir::new("elsewhere");
        #[cfg(windows)]
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(out.join("src"))
            .arg(&elsewhere)
            .output()
            .unwrap()
            .status
            .success();
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&elsewhere, out.join("src")).is_ok();
        assert!(made);
        let (code, detail) = ensure_outputs(&out, &rungs()).unwrap_err();
        assert_eq!(code, FailCode::Internal);
        assert!(detail.contains("not a real directory"), "{detail}");
        let out = out_with_poster("rung-file");
        std::fs::remove_dir(out.join("src")).unwrap();
        std::fs::write(out.join("src"), b"x").unwrap();
        assert!(
            ensure_outputs(&out, &rungs())
                .unwrap_err()
                .1
                .contains("not a real directory")
        );
    }

    /// What the transcode may write and what its playlists may list follow the limit the operator
    /// set, so every length the configuration accepts can be made: the floors are what a minute
    /// needs, and the ceiling is above what ten minutes need.
    #[test]
    fn the_output_limits_follow_the_configured_length() {
        assert_eq!(max_segments(60_000), crate::hls::MIN_SEGMENTS);
        assert_eq!(quota_files(60_000), 256);
        let rungs = 3;
        for ms in (1_000..=600_000u32).step_by(500) {
            let segments = usize::try_from((ms + CUT_SLACK_MS).div_ceil(SEGMENT_S * 1000)).unwrap();
            assert!(
                max_segments(ms) >= segments,
                "{ms} ms lists {segments} segments"
            );
            // A rung's segments, its init and its playlist, the poster and the master.
            let files = u64::try_from(segments).unwrap() * rungs + rungs * 2 + 2;
            assert!(quota_files(ms) >= files, "{ms} ms makes {files} files");
            assert!(quota_files(ms) <= QUOTA_CEILING_FILES);
        }
        assert!(quota_files(u32::MAX) <= QUOTA_CEILING_FILES);
    }
}
