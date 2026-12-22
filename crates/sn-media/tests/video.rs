#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The video helpers: the ffprobe JSON parser, the single limit check, the ladder and the ffmpeg
//! argument list, and the real ffprobe and ffmpeg runs when they are on PATH (DESIGN 4.9.4).

mod common;

use std::ffi::OsString;
use std::path::Path;

use common::{job_with_input, media_config, scratch, video_fixture};
use proptest::prelude::*;
use sn_media::UploadPurpose;
use sn_media::video::{
    Probe, Rung, check, ffmpeg_args, ffmpeg_or_skip, ladder, parse_ffprobe_json, probe, transcode,
};
use sn_media::worker::FailCode;

const MAX_MS: u32 = 60_000;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn captured(name: &str) -> Vec<u8> {
    std::fs::read(video_fixture("probe").join(format!("{name}.json"))).unwrap()
}

fn source(width: u32, height: u32, rotation: i32, has_audio: bool) -> Probe {
    Probe {
        format_name: "mov,mp4,m4a,3gp,3g2,mj2".into(),
        duration_ms: Some(10_000),
        width,
        height,
        rotation,
        video_index: 0,
        audio_index: has_audio.then_some(1),
        video_codec: "h264".into(),
        stream_count: if has_audio { 2 } else { 1 },
        sample_aspect: (1, 1),
        frame_rate_milli: 30_000,
        video_end_ms: None,
    }
}

/// Each fixture, the purpose it is uploaded for, and what `check` must answer.
const EXPECTED: &[(&str, UploadPurpose, Option<FailCode>)] = &[
    ("vertical_audio", UploadPurpose::ReelVideo, None),
    ("metadata", UploadPurpose::ReelVideo, None),
    ("fps60", UploadPurpose::PostVideo, None),
    ("sar", UploadPurpose::PostVideo, None),
    (
        "fast",
        UploadPurpose::PostVideo,
        Some(FailCode::FrameRateTooHigh),
    ),
    ("no_audio", UploadPurpose::StoryVideo, None),
    ("odd_pixfmt", UploadPurpose::PostVideo, None),
    ("rotated", UploadPurpose::ReelVideo, None),
    ("horizontal", UploadPurpose::PostVideo, None),
    (
        "horizontal",
        UploadPurpose::ReelVideo,
        Some(FailCode::NotVertical),
    ),
    // 61.0 s: within the 1 s past the limit that is accepted and cut.
    ("too_long", UploadPurpose::PostVideo, None),
    (
        "too_large",
        UploadPurpose::PostVideo,
        Some(FailCode::TooLarge),
    ),
    (
        "many_streams",
        UploadPurpose::PostVideo,
        Some(FailCode::BadContainer),
    ),
    (
        "audio_only",
        UploadPurpose::PostVideo,
        Some(FailCode::NoVideoStream),
    ),
    (
        "bad_container",
        UploadPurpose::PostVideo,
        Some(FailCode::BadContainer),
    ),
];

fn verdict(probe: &Probe, purpose: UploadPurpose) -> Option<FailCode> {
    check(probe, purpose, MAX_MS).err().map(|(code, _)| code)
}

#[test]
fn video_check_single_place() {
    for (name, purpose, expected) in EXPECTED {
        let probe = parse_ffprobe_json(&captured(name)).unwrap();
        assert_eq!(
            verdict(&probe, *purpose),
            *expected,
            "{name} as {purpose:?}"
        );
    }
    // Checks run in the order of DESIGN 4.9.4: the container is judged before anything else.
    let mut p = source(5000, 100, 0, true);
    p.format_name = "avi".into();
    p.duration_ms = Some(u32::MAX);
    p.video_codec = String::new();
    assert_eq!(
        verdict(&p, UploadPurpose::ReelVideo),
        Some(FailCode::BadContainer)
    );
    p.format_name = "matroska,webm".into();
    assert_eq!(
        verdict(&p, UploadPurpose::ReelVideo),
        Some(FailCode::NoVideoStream)
    );
    p.video_codec = "vp9".into();
    p.stream_count = 5;
    assert_eq!(
        verdict(&p, UploadPurpose::ReelVideo),
        Some(FailCode::BadContainer)
    );
    p.stream_count = 4;
    assert_eq!(
        verdict(&p, UploadPurpose::ReelVideo),
        Some(FailCode::TooLong)
    );
    p.duration_ms = Some(MAX_MS);
    assert_eq!(
        verdict(&p, UploadPurpose::ReelVideo),
        Some(FailCode::TooLarge)
    );
    p.width = 4096;
    assert_eq!(
        verdict(&p, UploadPurpose::ReelVideo),
        Some(FailCode::NotVertical)
    );
    assert_eq!(verdict(&p, UploadPurpose::PostVideo), None);
    // Vertical after rotation, and a square is not vertical.
    assert_eq!(
        verdict(&source(1920, 1080, 90, true), UploadPurpose::ReelVideo),
        None
    );
    assert_eq!(
        verdict(&source(1920, 1080, 270, true), UploadPurpose::ReelVideo),
        None
    );
    assert_eq!(
        verdict(&source(1080, 1920, 90, true), UploadPurpose::ReelVideo),
        Some(FailCode::NotVertical)
    );
    assert_eq!(
        verdict(&source(720, 720, 0, true), UploadPurpose::ReelVideo),
        Some(FailCode::NotVertical)
    );
    for code in [
        FailCode::BadContainer,
        FailCode::NoVideoStream,
        FailCode::TooLong,
        FailCode::TooLarge,
        FailCode::NotVertical,
    ] {
        assert!(code.is_deterministic(), "{code:?}");
    }
}

#[test]
fn ffprobe_json_fixtures() {
    let p = parse_ffprobe_json(&captured("vertical_audio")).unwrap();
    assert_eq!(
        p,
        Probe {
            format_name: "mov,mp4,m4a,3gp,3g2,mj2".into(),
            duration_ms: Some(2_000),
            width: 360,
            height: 640,
            rotation: 0,
            video_index: 0,
            audio_index: Some(1),
            video_codec: "h264".into(),
            stream_count: 2,
            sample_aspect: (1, 1),
            frame_rate_milli: 10_000,
            video_end_ms: None,
        }
    );
    let p = parse_ffprobe_json(&captured("sar")).unwrap();
    assert_eq!((p.width, p.height, p.sample_aspect), (180, 320, (2, 1)));
    let p = parse_ffprobe_json(&captured("fast")).unwrap();
    assert_eq!(p.frame_rate_milli, 1_000_000);
    let p = parse_ffprobe_json(&captured("metadata")).unwrap();
    assert_eq!((p.stream_count, p.audio_index.is_some()), (4, true));
    let p = parse_ffprobe_json(&captured("rotated")).unwrap();
    assert_eq!(
        (p.width, p.height, p.rotation, p.audio_index),
        (640, 360, 90, None)
    );
    let p = parse_ffprobe_json(&captured("odd_pixfmt")).unwrap();
    assert_eq!(
        (p.format_name.as_str(), p.width, p.height, p.duration_ms),
        ("matroska,webm", 240, 426, Some(1_000))
    );
    let p = parse_ffprobe_json(&captured("too_long")).unwrap();
    assert_eq!(p.duration_ms, Some(61_000));
    let p = parse_ffprobe_json(&captured("many_streams")).unwrap();
    assert_eq!((p.stream_count, p.audio_index.is_some()), (5, true));
    let p = parse_ffprobe_json(&captured("audio_only")).unwrap();
    assert_eq!(
        (
            p.video_codec.as_str(),
            p.width,
            p.height,
            p.audio_index.is_some()
        ),
        ("", 0, 0, true)
    );
    let p = parse_ffprobe_json(&captured("bad_container")).unwrap();
    assert_eq!(
        (p.format_name.as_str(), p.video_codec.as_str()),
        ("avi", "mpeg4")
    );
}

fn probe_json(duration: &str, streams: &str) -> Vec<u8> {
    format!(r#"{{"streams":[{streams}],"format":{{"format_name":"mov,mp4,m4a,3gp,3g2,mj2","duration":{duration}}}}}"#).into_bytes()
}

const VIDEO: &str = r#"{"codec_type":"video","codec_name":"h264","width":720,"height":1280}"#;

/// The parse and the check together, as the server runs them.
fn judged(json: &[u8]) -> Result<(), FailCode> {
    let probe = parse_ffprobe_json(json).map_err(|(code, _)| code)?;
    check(&probe, UploadPurpose::ReelVideo, MAX_MS).map_err(|(code, _)| code)
}

#[test]
fn ffprobe_json_never_panics() {
    let ten_thousand = vec![VIDEO; 10_000].join(",");
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    let cases: Vec<(&str, Vec<u8>, FailCode)> = vec![
        (
            "negative duration",
            probe_json(r#""-5.0""#, VIDEO),
            FailCode::Corrupt,
        ),
        (
            "nan duration",
            probe_json(r#""nan""#, VIDEO),
            FailCode::Corrupt,
        ),
        (
            "infinite duration",
            probe_json(r#""inf""#, VIDEO),
            FailCode::Corrupt,
        ),
        (
            "ten hour duration",
            probe_json(r#""36000.0""#, VIDEO),
            FailCode::TooLong,
        ),
        (
            "huge duration",
            probe_json(r#""1e300""#, VIDEO),
            FailCode::TooLong,
        ),
        (
            "numeric duration",
            probe_json("12", VIDEO),
            FailCode::Corrupt,
        ),
        (
            "missing duration",
            br#"{"streams":[],"format":{"format_name":"matroska,webm"}}"#.to_vec(),
            FailCode::NoVideoStream,
        ),
        (
            "missing streams",
            br#"{"format":{"format_name":"matroska,webm","duration":"1.0"}}"#.to_vec(),
            FailCode::Corrupt,
        ),
        (
            "missing format",
            format!(r#"{{"streams":[{VIDEO}]}}"#).into_bytes(),
            FailCode::Corrupt,
        ),
        (
            "ten thousand streams",
            probe_json(r#""1.0""#, &ten_thousand),
            FailCode::BadContainer,
        ),
        (
            "no streams",
            probe_json(r#""1.0""#, ""),
            FailCode::NoVideoStream,
        ),
        (
            "negative width",
            probe_json(
                r#""1.0""#,
                r#"{"codec_type":"video","codec_name":"h264","width":-720,"height":1280}"#,
            ),
            FailCode::Corrupt,
        ),
        (
            "zero width",
            probe_json(
                r#""1.0""#,
                r#"{"codec_type":"video","codec_name":"h264","width":0,"height":1280}"#,
            ),
            FailCode::Corrupt,
        ),
        (
            "huge width",
            probe_json(
                r#""1.0""#,
                r#"{"codec_type":"video","codec_name":"h264","width":99999999999999,"height":1280}"#,
            ),
            FailCode::TooLarge,
        ),
        (
            "fractional width",
            probe_json(
                r#""1.0""#,
                r#"{"codec_type":"video","codec_name":"h264","width":7.5,"height":1280}"#,
            ),
            FailCode::Corrupt,
        ),
        (
            "missing codec",
            probe_json(
                r#""1.0""#,
                r#"{"codec_type":"video","width":720,"height":1280}"#,
            ),
            FailCode::Corrupt,
        ),
        (
            "huge rotation",
            probe_json(
                r#""1.0""#,
                r#"{"codec_type":"video","codec_name":"h264","width":1280,"height":720,"side_data_list":[{"rotation":-9223372036854775808}]}"#,
            ),
            FailCode::NotVertical,
        ),
        (
            "string rotation",
            probe_json(
                r#""1.0""#,
                r#"{"codec_type":"video","codec_name":"h264","width":1280,"height":720,"side_data_list":[{"rotation":"x"}]}"#,
            ),
            FailCode::Corrupt,
        ),
        (
            "streams not a list",
            br#"{"streams":{},"format":{"format_name":"matroska,webm","duration":"1.0"}}"#.to_vec(),
            FailCode::Corrupt,
        ),
        (
            "not utf-8",
            b"{\"streams\":[],\"format\":{\"format_name\":\"\xff\xfe\",\"duration\":\"1.0\"}}"
                .to_vec(),
            FailCode::Corrupt,
        ),
        ("deep nesting", deep.into_bytes(), FailCode::Corrupt),
        ("empty", Vec::new(), FailCode::Corrupt),
        (
            "ffprobe failure output",
            b"{\n\n}".to_vec(),
            FailCode::Corrupt,
        ),
    ];
    for (name, json, expected) in cases {
        assert_eq!(judged(&json), Err(expected), "{name}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn ffprobe_json_arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..1024)) {
        let _ = judged(&bytes);
    }

    #[test]
    fn ffprobe_json_hostile_values_never_panic(
        duration in prop_oneof![any::<f64>().prop_map(|d| format!("\"{d}\"")), any::<i64>().prop_map(|d| d.to_string()), Just("null".to_string())],
        width in any::<i64>(),
        height in prop_oneof![any::<i64>().prop_map(|h| h.to_string()), any::<f64>().prop_map(|h| format!("{h:?}")), Just("\"1\"".to_string())],
        rotation in any::<i64>(),
        streams in 0usize..12,
    ) {
        let stream = format!(r#"{{"codec_type":"video","codec_name":"h264","width":{width},"height":{height},"side_data_list":[{{"rotation":{rotation}}}]}}"#);
        let _ = judged(&probe_json(&duration, &vec![stream.as_str(); streams].join(",")));
    }
}

fn rungs(probe: &Probe) -> Vec<(&'static str, u32, u32)> {
    ladder(probe)
        .iter()
        .map(|r| (r.name, r.width, r.height))
        .collect()
}

#[test]
fn ladder_never_upscales() {
    assert_eq!(
        rungs(&source(1080, 1920, 0, true)),
        vec![("720", 720, 1280), ("480", 480, 854), ("360", 360, 640)]
    );
    assert_eq!(
        rungs(&source(600, 1066, 0, true)),
        vec![("480", 480, 852), ("360", 360, 640)]
    );
    assert_eq!(rungs(&source(360, 640, 0, true)), vec![("360", 360, 640)]);
    let full = ladder(&source(1080, 1920, 0, true));
    let shape: Vec<_> = full
        .iter()
        .map(|r| (r.video_kbps, r.audio_kbps, r.profile))
        .collect();
    assert_eq!(
        shape,
        vec![(1600, 96, "high"), (800, 64, "main"), (450, 48, "main")]
    );
}

proptest! {
    #[test]
    fn ladder_never_upscales_any_source(width in 2u32..5000, height in 2u32..5000, quarter in 0i32..4, audio in any::<bool>()) {
        let p = source(width, height, quarter * 90, audio);
        let (w, h) = if quarter % 2 == 1 { (height, width) } else { (width, height) };
        let short = w.min(h);
        let rungs = ladder(&p);
        prop_assert!(!rungs.is_empty());
        for r in &rungs {
            prop_assert!(r.width.min(r.height) <= short, "{:?} from {}x{}", r, w, h);
            prop_assert_eq!(r.width % 2, 0);
            prop_assert_eq!(r.height % 2, 0);
            prop_assert!(r.width <= w.max(2) && r.height <= h.max(2), "{:?} larger than {}x{}", r, w, h);
            if r.name != "src" {
                prop_assert!(r.width <= 1280 && r.height <= 1280, "{:?} outside every box", r);
            }
            prop_assert_eq!(r.audio_kbps == 0, !audio);
            // The aspect ratio is kept to within the rounding to even numbers: one or two pixels
            // on a side that may also be clamped to 2.
            let skew = (u64::from(r.width) * u64::from(h)).abs_diff(u64::from(r.height) * u64::from(w));
            prop_assert!(skew <= 2 * u64::from(w.max(h)) + 4 * u64::from(w.min(h)), "{:?} from {}x{}", r, w, h);
        }
    }
}

/// Each rung fits inside its box keeping the source's aspect ratio, with even sides, and is never
/// stretched or upscaled.
#[test]
fn ladder_keeps_aspect_ratio() {
    type Case = ((u32, u32), Vec<(&'static str, u32, u32)>);
    let cases: [Case; 6] = [
        (
            (1920, 1080),
            vec![("720", 1280, 720), ("480", 854, 480), ("360", 640, 360)],
        ),
        (
            (1080, 1080),
            vec![("720", 720, 720), ("480", 480, 480), ("360", 360, 360)],
        ),
        (
            (1080, 1350),
            vec![("720", 720, 900), ("480", 480, 600), ("360", 360, 450)],
        ),
        (
            (1080, 1920),
            vec![("720", 720, 1280), ("480", 480, 854), ("360", 360, 640)],
        ),
        (
            (2560, 1080),
            vec![("720", 1280, 540), ("480", 854, 360), ("360", 640, 270)],
        ),
        (
            (1001, 1777),
            vec![("720", 720, 1278), ("480", 480, 852), ("360", 360, 640)],
        ),
    ];
    for ((w, h), expected) in cases {
        assert_eq!(rungs(&source(w, h, 0, true)), expected, "{w}x{h}");
    }
    // A 4:5 source smaller than the 720 box on its long side is not upscaled to fill it.
    assert_eq!(rungs(&source(720, 900, 0, true))[0], ("720", 720, 900));
}

#[test]
fn ladder_horizontal_swaps() {
    assert_eq!(
        rungs(&source(1920, 1080, 0, true)),
        vec![("720", 1280, 720), ("480", 854, 480), ("360", 640, 360)]
    );
    // Stored vertical with a quarter turn: displayed horizontal.
    assert_eq!(
        rungs(&source(1080, 1920, 90, true)),
        vec![("720", 1280, 720), ("480", 854, 480), ("360", 640, 360)]
    );
    // Stored horizontal with a quarter turn: displayed vertical.
    assert_eq!(
        rungs(&source(1920, 1080, 270, true)),
        vec![("720", 720, 1280), ("480", 480, 854), ("360", 360, 640)]
    );
}

#[test]
fn ladder_below_360_single_rung() {
    let expected = vec![Rung {
        name: "src",
        width: 240,
        height: 426,
        video_kbps: 450,
        audio_kbps: 48,
        profile: "main",
    }];
    assert_eq!(ladder(&source(240, 426, 0, true)), expected);
    assert_eq!(
        ladder(&source(241, 427, 0, true)),
        expected,
        "rounded down to even numbers"
    );
    assert_eq!(rungs(&source(427, 241, 0, false)), vec![("src", 426, 240)]);
    assert_eq!(
        ladder(&source(427, 241, 0, false))[0].audio_kbps,
        0,
        "no audio rung without an audio stream"
    );
}

fn strings(args: &[OsString]) -> Vec<String> {
    args.iter()
        .map(|a| a.to_str().unwrap().to_string())
        .collect()
}

fn golden(audio: bool) -> Vec<String> {
    let mut g: Vec<&str> = vec![
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
        "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm",
        "-threads",
        "4",
        "-i",
        "/w/in/input",
    ];
    g.extend(["-filter_complex", "[0:0]split=4[v0][v1][v2][vp];[v0]scale=720:1280,setsar=1[o0];[v1]scale=480:854,setsar=1[o1];[v2]scale=360:640,setsar=1[o2];[vp]select='eq(n,0)+gte(t,0.5)*eq(selected_n,1)*lt(prev_selected_t,0.5)',scale=608:1080:threads=1,setsar=1[p]"]);
    if audio {
        g.extend([
            "-map", "[o0]", "-map", "0:1", "-map", "[o1]", "-map", "0:1", "-map", "[o2]", "-map",
            "0:1",
        ]);
    } else {
        g.extend(["-map", "[o0]", "-map", "[o1]", "-map", "[o2]"]);
    }
    g.extend([
        "-map_metadata",
        "-1",
        "-map_metadata:s",
        "-1",
        "-map_chapters",
        "-1",
    ]);
    g.extend([
        "-c:v",
        "libx264",
        "-pix_fmt",
        "yuv420p",
        "-threads",
        "4",
        "-preset",
        "veryfast",
        "-sc_threshold",
        "0",
        "-force_key_frames",
        "expr:gte(t,n_forced*2)",
        "-fpsmax",
        "30",
    ]);
    g.extend([
        "-profile:v:0",
        "high",
        "-b:v:0",
        "1600k",
        "-maxrate:v:0",
        "1760k",
        "-bufsize:v:0",
        "3200k",
    ]);
    g.extend([
        "-profile:v:1",
        "main",
        "-b:v:1",
        "800k",
        "-maxrate:v:1",
        "880k",
        "-bufsize:v:1",
        "1600k",
    ]);
    g.extend([
        "-profile:v:2",
        "main",
        "-b:v:2",
        "450k",
        "-maxrate:v:2",
        "495k",
        "-bufsize:v:2",
        "900k",
    ]);
    if audio {
        g.extend([
            "-c:a", "aac", "-b:a:0", "96k", "-b:a:1", "64k", "-b:a:2", "48k", "-ac", "2",
        ]);
    }
    g.extend([
        "-t",
        "60.000",
        "-f",
        "hls",
        "-hls_time",
        "6",
        "-hls_playlist_type",
        "vod",
        "-hls_segment_type",
        "fmp4",
        "-hls_flags",
        "independent_segments",
    ]);
    g.extend([
        "-hls_fmp4_init_filename",
        "init.mp4",
        "-hls_segment_filename",
        "/w/out/%v/seg_%05d.m4s",
    ]);
    g.push("-var_stream_map");
    g.push(if audio {
        "v:0,a:0,name:720 v:1,a:1,name:480 v:2,a:2,name:360"
    } else {
        "v:0,name:720 v:1,name:480 v:2,name:360"
    });
    g.push("/w/out/%v/index.m3u8");
    g.extend([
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
        "/w/out/poster.jpg",
    ]);
    g.into_iter().map(String::from).collect()
}

#[test]
fn ffmpeg_args_golden() {
    for audio in [true, false] {
        let p = source(1080, 1920, 0, audio);
        let args = ffmpeg_args(
            Path::new("/w/in/input"),
            Path::new("/w/out"),
            &p,
            &ladder(&p),
            60_000,
            4,
        );
        assert_eq!(strings(&args), golden(audio), "audio {audio}");
    }
    // A video that ends before the cut has its audio cut where the video ends.
    for (end, audio) in [(10_250, true), (60_000, true), (10_250, false)] {
        let p = Probe {
            video_end_ms: Some(end),
            ..source(1080, 1920, 0, audio)
        };
        let args = strings(&ffmpeg_args(
            Path::new("/w/in/input"),
            Path::new("/w/out"),
            &p,
            &ladder(&p),
            60_000,
            4,
        ));
        let mut expected = golden(audio);
        if audio && end < 60_000 {
            let at = expected.iter().position(|a| a == "-ac").unwrap() + 2;
            expected.splice(at..at, ["-af".to_owned(), "atrim=end=10.250".to_owned()]);
        }
        assert_eq!(args, expected, "end {end} audio {audio}");
    }
}

/// The argument list holds only server chosen values: paths go through unchanged as single
/// arguments (no shell, no quoting), nothing else varies with the upload, the protocol whitelist
/// comes before the only input, stdin is closed, and no input format is pinned (DESIGN 4.9.4
/// names none).
#[test]
fn ffmpeg_args_pin_protocols_and_take_no_upload_values() {
    let input = Path::new("/w/in/in put;$(x)'\"");
    let p = source(360, 640, 0, true);
    let args = strings(&ffmpeg_args(
        input,
        Path::new("/w/out"),
        &p,
        &ladder(&p),
        60_000,
        4,
    ));
    assert_eq!(args[0], "-nostdin");
    let i = args.iter().position(|a| a == "-i").unwrap();
    assert_eq!(args[i + 1], input.to_str().unwrap());
    assert_eq!(args.iter().filter(|a| *a == "-i").count(), 1);
    let w = args
        .iter()
        .position(|a| a == "-protocol_whitelist")
        .unwrap();
    assert!(w < i);
    assert_eq!(args[w + 1], "file");
    assert!(
        !args[..i].contains(&"-f".to_string()),
        "no input format option"
    );
    let a = strings(&ffmpeg_args(
        Path::new("/w/in/input"),
        Path::new("/w/out"),
        &p,
        &ladder(&p),
        60_000,
        4,
    ));
    let other = Probe {
        duration_ms: Some(1),
        format_name: "matroska,webm".into(),
        video_codec: "vp9".into(),
        ..source(360, 640, 0, true)
    };
    let b = strings(&ffmpeg_args(
        Path::new("/w/in/input"),
        Path::new("/w/out"),
        &other,
        &ladder(&other),
        60_000,
        4,
    ));
    assert_eq!(
        a, b,
        "only the size, streams and audio of the source reach the arguments"
    );
}

/// The media configuration with ffmpeg and ffprobe from PATH, in a process whose environment
/// names the harness binary, which is also the confining launcher on Linux. None when the test
/// ran in a child copy of itself, or when ffmpeg is missing and not required.
fn ffmpeg_cfg(test: &str) -> Option<sn_core::MediaConfig> {
    if !common::worker_env_ready(test) {
        return None;
    }
    let (ffmpeg, ffprobe) = ffmpeg_or_skip(&format!("video::{test}"))?;
    let mut cfg = media_config();
    cfg.ffmpeg = ffmpeg;
    cfg.ffprobe = ffprobe;
    Some(cfg)
}

/// The real ffprobe agrees with the captured JSON, and every fixture gets its verdict.
#[test]
fn probe_real_fixtures() {
    let Some(cfg) = ffmpeg_cfg("probe_real_fixtures") else {
        return;
    };
    let rt = runtime();
    let files = [
        ("vertical_audio", "mp4"),
        ("no_audio", "mp4"),
        ("odd_pixfmt", "mkv"),
        ("rotated", "mp4"),
        ("horizontal", "mp4"),
        ("too_long", "mkv"),
        ("too_large", "mp4"),
        ("many_streams", "mkv"),
        ("audio_only", "m4a"),
        ("bad_container", "avi"),
        ("metadata", "mp4"),
        ("fps60", "mp4"),
        ("sar", "mp4"),
        ("fast", "mp4"),
    ];
    for (name, purpose, expected) in EXPECTED {
        let ext = files.iter().find(|(n, _)| n == name).unwrap().1;
        let (input, _) = job_with_input(name, &video_fixture(&format!("{name}.{ext}")));
        if *name == "bad_container" {
            // FFmpeg's own demuxer whitelist refuses AVI before ffprobe reports anything.
            let (code, detail) = rt.block_on(probe(&cfg, &input)).unwrap_err();
            assert_eq!(code, FailCode::BadContainer, "{detail}");
            assert!(detail.contains("whitelist"), "{detail}");
            continue;
        }
        let p = rt.block_on(probe(&cfg, &input)).unwrap();
        // The packet scan's end is not in the captured JSON: compared apart. The video ends at
        // most a frame and a half after the file's duration, earlier when audio outlasts it.
        assert_eq!(p.video_end_ms.is_some(), *name != "audio_only", "{name}");
        if let (Some(end), Some(duration)) = (p.video_end_ms, p.duration_ms) {
            assert!(end <= duration + 50, "{name}: ends {end}, lasts {duration}");
        }
        let scanned = Probe {
            video_end_ms: None,
            ..p.clone()
        };
        assert_eq!(
            scanned,
            parse_ffprobe_json(&captured(name)).unwrap(),
            "{name}"
        );
        assert_eq!(verdict(&p, *purpose), *expected, "{name}");
    }
    let (input, _) = job_with_input("not-video", &video_fixture("not_a_video.bin"));
    assert_eq!(
        rt.block_on(probe(&cfg, &input)).unwrap_err().0,
        FailCode::Corrupt
    );
}

/// One rendition's init segment and first media segment, joined, probed as an MP4.
fn rendition_size(
    cfg: &sn_core::MediaConfig,
    rt: &tokio::runtime::Runtime,
    dir: &Path,
) -> (u32, u32) {
    let joined_dir = scratch("joined").join("in");
    std::fs::create_dir_all(&joined_dir).unwrap();
    let mut bytes = std::fs::read(dir.join("init.mp4")).unwrap();
    bytes.extend(std::fs::read(dir.join("seg_00000.m4s")).unwrap());
    let joined = joined_dir.join("input");
    std::fs::write(&joined, bytes).unwrap();
    let p = rt.block_on(probe(cfg, &joined)).unwrap();
    (p.width, p.height)
}

/// Every fixture that passes the check transcodes: with and without audio, rotated, 4:4:4, 10 bit
/// and shorter than the poster seek. Each rendition has the ladder's size and a poster exists.
#[test]
fn transcode_ladder_with_and_without_audio() {
    let Some(cfg) = ffmpeg_cfg("transcode_ladder_with_and_without_audio") else {
        return;
    };
    let rt = runtime();
    for (fixture, size, audio) in [
        ("vertical_audio.mp4", (360, 640), true),
        ("no_audio.mp4", (240, 426), false),
        ("rotated.mp4", (360, 640), false),
        ("odd_pixfmt.mkv", (240, 426), false),
        ("ten_bit.mkv", (240, 426), false),
        ("short.mp4", (240, 426), false),
    ] {
        let (input, out) = job_with_input(fixture, &video_fixture(fixture));
        let p = rt.block_on(probe(&cfg, &input)).unwrap();
        assert_eq!(p.audio_index.is_some(), audio, "{fixture}");
        assert_eq!(
            check(&p, UploadPurpose::PostVideo, MAX_MS),
            Ok(()),
            "{fixture}"
        );
        let rungs = ladder(&p);
        assert_eq!(rungs.len(), 1, "{fixture}");
        rt.block_on(transcode(&cfg, &input, &out, &p, &rungs))
            .unwrap_or_else(|e| panic!("{fixture}: {e:?}"));
        assert!(
            !out.join("master.m3u8").exists(),
            "{fixture}: the parent writes the master"
        );
        let dir = out.join(rungs[0].name);
        let playlist = std::fs::read_to_string(dir.join("index.m3u8")).unwrap();
        assert!(
            playlist.contains("#EXT-X-MAP:URI=\"init.mp4\""),
            "{fixture}: {playlist}"
        );
        assert!(playlist.contains("#EXT-X-PLAYLIST-TYPE:VOD"), "{fixture}");
        assert_eq!(rendition_size(&cfg, &rt, &dir), size, "{fixture}");
        let poster = image::open(out.join("poster.jpg")).unwrap();
        // The poster is a frame of the source at its displayed size, so the rotated clip's is vertical.
        assert!(
            poster.height() > poster.width(),
            "{fixture}: poster {}x{}",
            poster.width(),
            poster.height()
        );
    }
}

/// THREAT-MODEL section 9 `ffmpeg_no_network`: an HLS input naming an `http://` segment and a
/// concat list naming `/etc/passwd` are refused before any transcode. On Linux, ffmpeg run through
/// the confining launcher with network protocols explicitly whitelisted still cannot reach a
/// listener on loopback, because the seccomp filter refuses `socket`.
#[test]
fn ffmpeg_no_network() {
    let Some(cfg) = ffmpeg_cfg("ffmpeg_no_network") else {
        return;
    };
    let rt = runtime();
    for fixture in ["remote.m3u8", "concat.ffconcat"] {
        let (input, _) = job_with_input(fixture, &video_fixture(fixture));
        let refused = rt
            .block_on(probe(&cfg, &input))
            .and_then(|p| check(&p, UploadPurpose::PostVideo, MAX_MS));
        let (code, detail) = refused.unwrap_err();
        assert!(
            matches!(code, FailCode::BadContainer | FailCode::Corrupt),
            "{fixture}: {code:?} {detail}"
        );
    }
    #[cfg(target_os = "linux")]
    {
        use std::io::Read;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/x.ts", listener.local_addr().unwrap());
        let (input, out) = job_with_input("network", &video_fixture("no_audio.mp4"));
        let spec = sn_media::sandbox::SandboxSpec {
            read_dirs: vec![input.parent().unwrap().to_path_buf()],
            write_dir: out.clone(),
            exec: cfg.ffmpeg.clone(),
            memory_bytes: 2 << 30,
            cpu_seconds: 60,
            file_bytes: 1 << 20,
            open_files: 64,
            no_new_processes: false,
            allow_weak: true,
            log_denied: false,
        };
        let prepared = sn_media::sandbox::prepare(&spec).unwrap();
        let output = rt.block_on(async {
            let mut cmd = sn_media::sandbox::command(&prepared, &cfg.ffmpeg);
            cmd.args([
                "-nostdin",
                "-protocol_whitelist",
                "file,http,tcp",
                "-i",
                &url,
                "-f",
                "null",
                "-",
            ]);
            cmd.stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped());
            cmd.output().await.unwrap()
        });
        assert!(!output.status.success());
        let mut buf = [0u8; 1];
        match listener.accept() {
            Ok((mut s, _)) => panic!("ffmpeg connected: {:?}", s.read(&mut buf)),
            Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock),
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("Operation not permitted"), "{stderr}");
    }
}

/// Non square pixels: the ladder works on the shown size, stored width times the sample aspect
/// ratio, and every rendition gets square pixels (`setsar=1`).
#[test]
fn ladder_honours_sample_aspect() {
    let mut p = source(180, 320, 0, false);
    p.sample_aspect = (2, 1);
    assert_eq!(rungs(&p), vec![("src", 360, 320)]);
    let mut p = source(720, 480, 0, true);
    p.sample_aspect = (32, 27);
    assert_eq!(rungs(&p), vec![("480", 852, 480), ("360", 640, 360)]);
}

/// A side under 2 pixels and a frame rate above 120 are refused by the single check, in the
/// documented order after the size checks.
#[test]
fn tiny_and_fast_sources_refused() {
    let mut p = source(1, 640, 0, false);
    assert_eq!(
        verdict(&p, UploadPurpose::PostVideo),
        Some(FailCode::TooSmall)
    );
    p.width = 360;
    p.frame_rate_milli = 120_001;
    assert_eq!(
        verdict(&p, UploadPurpose::PostVideo),
        Some(FailCode::FrameRateTooHigh)
    );
    p.frame_rate_milli = 120_000;
    assert_eq!(verdict(&p, UploadPurpose::PostVideo), None);
    for code in [FailCode::TooSmall, FailCode::FrameRateTooHigh] {
        assert!(code.is_deterministic());
    }
}

#[test]
fn ffprobe_frame_rates_and_aspects_parsed_defensively() {
    let stream = |extra: &str| {
        format!(r#"{{"codec_type":"video","codec_name":"h264","width":360,"height":640{extra}}}"#)
    };
    for (extra, rate, aspect) in [
        (r#","avg_frame_rate":"30000/1001""#, 29_970, (1, 1)),
        (
            r#","avg_frame_rate":"0/0","r_frame_rate":"25/1""#,
            0,
            (1, 1),
        ),
        (
            r#","avg_frame_rate":"0/0","r_frame_rate":"1000/1""#,
            0,
            (1, 1),
        ),
        (r#","avg_frame_rate":"1/0""#, 0, (1, 1)),
        (
            r#","avg_frame_rate":"18446744073709551615/1""#,
            u32::MAX,
            (1, 1),
        ),
        (r#","avg_frame_rate":"x""#, 0, (1, 1)),
        (r#","sample_aspect_ratio":"0:1""#, 0, (1, 1)),
        (r#","sample_aspect_ratio":"4:3""#, 0, (4, 3)),
        (r#","sample_aspect_ratio":"4:0""#, 0, (1, 1)),
    ] {
        let p = parse_ffprobe_json(&probe_json(r#""1.0""#, &stream(extra))).unwrap();
        assert_eq!(
            (p.frame_rate_milli, p.sample_aspect),
            (rate, aspect),
            "{extra}"
        );
    }
}

/// THREAT-MODEL T15: a playlist renamed to the server's input name is
/// refused by FFmpeg's own demuxer whitelist, so it never opens what the playlist names.
#[test]
fn renamed_playlist_refused_by_the_format_whitelist() {
    let Some(cfg) = ffmpeg_cfg("renamed_playlist_refused_by_the_format_whitelist") else {
        return;
    };
    let rt = runtime();
    let outside = scratch("outside").join("secret.ts");
    std::fs::copy(video_fixture("vertical_audio.mp4"), &outside).unwrap();
    let playlist = format!(
        "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\nfile:{}\n#EXT-X-ENDLIST\n",
        outside.display()
    );
    let (input, _) = job_with_input("playlist", &video_fixture("remote.m3u8"));
    std::fs::write(&input, playlist).unwrap();
    let (code, detail) = rt.block_on(probe(&cfg, &input)).unwrap_err();
    // FFmpeg 9.1's HLS demuxer refuses the renamed playlist itself (corrupt); the whitelist is
    // the second line (bad_container): either way nothing the playlist names is opened.
    assert!(
        matches!(code, FailCode::BadContainer | FailCode::Corrupt),
        "{code:?}: {detail}"
    );
    let (input, _) = job_with_input("concat", &video_fixture("concat.ffconcat"));
    let (code, detail) = rt.block_on(probe(&cfg, &input)).unwrap_err();
    assert!(
        matches!(code, FailCode::BadContainer | FailCode::Corrupt),
        "{code:?}: {detail}"
    );
}

/// The metadata leak: a title, comment, location, creation time, encoder tag, handler
/// names, a chapter and a subtitle in the source; none of them in any output, by bytes and by
/// ffprobe, and the rotated source still comes out upright with no display matrix left.
#[test]
fn source_metadata_never_reaches_renditions() {
    let Some(cfg) = ffmpeg_cfg("source_metadata_never_reaches_renditions") else {
        return;
    };
    let rt = runtime();
    let (input, out) = job_with_input("metadata", &video_fixture("metadata.mp4"));
    let p = rt.block_on(probe(&cfg, &input)).unwrap();
    rt.block_on(transcode(&cfg, &input, &out, &p, &ladder(&p)))
        .unwrap();
    let mut files = Vec::new();
    let mut dirs = vec![out.clone()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path)
            } else {
                files.push(path)
            }
        }
    }
    assert!(files.len() >= 4);
    for file in &files {
        let bytes = std::fs::read(file).unwrap();
        for needle in [
            &b"PLANTED"[..],
            b"46.5191",
            b"loci",
            b"2020-01-02",
            b"\xa9nam",
            b"\xa9cmt",
            b"\xa9xyz",
        ] {
            assert!(
                !bytes.windows(needle.len()).any(|w| w == needle),
                "{} holds {:?}",
                file.display(),
                String::from_utf8_lossy(needle)
            );
        }
    }
    let dir = out.join(ladder(&p)[0].name);
    let joined = scratch("joined-meta").join("in");
    std::fs::create_dir_all(&joined).unwrap();
    let mut bytes = std::fs::read(dir.join("init.mp4")).unwrap();
    bytes.extend(std::fs::read(dir.join("seg_00000.m4s")).unwrap());
    std::fs::write(joined.join("input"), bytes).unwrap();
    let json = std::process::Command::new(&cfg.ffprobe)
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            "-show_chapters",
        ])
        .arg(joined.join("input"))
        .output()
        .unwrap()
        .stdout;
    let text = String::from_utf8(json).unwrap();
    for needle in [
        "PLANTED",
        "\"location",
        "creation_time",
        "\"subtitle\"",
        "\"data\"",
        "rotation",
    ] {
        assert!(
            !text.contains(needle),
            "rendition probe holds {needle}: {text}"
        );
    }

    let (input, out) = job_with_input("upright", &video_fixture("rotated.mp4"));
    let p = rt.block_on(probe(&cfg, &input)).unwrap();
    rt.block_on(transcode(&cfg, &input, &out, &p, &ladder(&p)))
        .unwrap();
    let dir = out.join(ladder(&p)[0].name);
    let joined = scratch("joined-rot").join("in");
    std::fs::create_dir_all(&joined).unwrap();
    let mut bytes = std::fs::read(dir.join("init.mp4")).unwrap();
    bytes.extend(std::fs::read(dir.join("seg_00000.m4s")).unwrap());
    std::fs::write(joined.join("input"), bytes).unwrap();
    let r = rt.block_on(probe(&cfg, &joined.join("input"))).unwrap();
    assert_eq!(
        (r.width, r.height, r.rotation),
        (360, 640, 0),
        "pixels turned, no display matrix"
    );
}

/// Renditions are capped at 30 frames per second.
#[test]
fn renditions_capped_at_30_fps() {
    let Some(cfg) = ffmpeg_cfg("renditions_capped_at_30_fps") else {
        return;
    };
    let rt = runtime();
    let (input, out) = job_with_input("fps60", &video_fixture("fps60.mp4"));
    let p = rt.block_on(probe(&cfg, &input)).unwrap();
    assert_eq!(p.frame_rate_milli, 60_000);
    rt.block_on(transcode(&cfg, &input, &out, &p, &ladder(&p)))
        .unwrap();
    let dir = out.join(ladder(&p)[0].name);
    let joined = scratch("joined-fps").join("in");
    std::fs::create_dir_all(&joined).unwrap();
    let mut bytes = std::fs::read(dir.join("init.mp4")).unwrap();
    bytes.extend(std::fs::read(dir.join("seg_00000.m4s")).unwrap());
    std::fs::write(joined.join("input"), bytes).unwrap();
    let r = rt.block_on(probe(&cfg, &joined.join("input"))).unwrap();
    assert!(
        r.frame_rate_milli <= 30_000 && r.frame_rate_milli > 0,
        "{}",
        r.frame_rate_milli
    );
}

/// The poster branch's select, taken from the argument list, passes at most two frames in all:
/// frame 0 and the first at or after 0.5 s, then nothing, so the branch scales two frames and not
/// the whole clip. A clip whose first frame is already past 0.5 s passes that frame alone.
#[test]
fn poster_branch_passes_two_frames_at_most() {
    let Some((ffmpeg, _)) = ffmpeg_or_skip("video::poster_branch_passes_two_frames_at_most") else {
        return;
    };
    let p = source(360, 640, 0, false);
    let args = strings(&ffmpeg_args(
        Path::new("/w/in/input"),
        Path::new("/w/out"),
        &p,
        &ladder(&p),
        60_000,
        4,
    ));
    let graph = &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1];
    let select = graph
        .split(";[vp]")
        .nth(1)
        .and_then(|branch| branch.split(",scale=").next())
        .unwrap();
    assert!(select.starts_with("select="), "{graph}");
    for (lead, expected) in [("0", vec!["0", "0.5"]), ("2", vec!["2"])] {
        let output = std::process::Command::new(&ffmpeg)
            .args(["-nostdin", "-hide_banner", "-f", "lavfi", "-i"])
            .arg("testsrc2=s=64x64:r=30:d=5")
            .arg("-vf")
            .arg(format!("setpts=PTS+{lead}/TB,{select},showinfo"))
            .args(["-f", "null", "-"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let log = String::from_utf8_lossy(&output.stderr);
        let passed: Vec<&str> = log
            .lines()
            .filter(|l| l.contains("Parsed_showinfo") && l.contains(" n:"))
            .filter_map(|l| l.split("pts_time:").nth(1)?.split_whitespace().next())
            .collect();
        assert_eq!(passed, expected, "lead {lead}: {select}");
    }
}

/// AVI, FLV, MPEG-TS and GIF are refused by FFmpeg's demuxer whitelist and report
/// `bad_container`; an MP4 cut before its index reports `corrupt` ("moov atom not found").
#[test]
fn whitelist_and_decode_failures_classified() {
    let Some(cfg) = ffmpeg_cfg("whitelist_and_decode_failures_classified") else {
        return;
    };
    let rt = runtime();
    for fixture in [
        "bad_container.avi",
        "bad_container.flv",
        "bad_container.ts",
        "bad_container.gif",
    ] {
        let (input, _) = job_with_input(fixture, &video_fixture(fixture));
        let (code, detail) = rt.block_on(probe(&cfg, &input)).unwrap_err();
        assert_eq!(code, FailCode::BadContainer, "{fixture}: {detail}");
    }
    let (input, _) = job_with_input("truncated", &video_fixture("truncated.mp4"));
    let (code, detail) = rt.block_on(probe(&cfg, &input)).unwrap_err();
    assert_eq!(code, FailCode::Corrupt, "{detail}");
    assert!(detail.contains("moov atom not found"), "{detail}");
}

/// `transcode` refuses paths outside one job like `run_image` (an earlier version wrote through
/// `out/../../escape`), and the poster has square pixels.
#[test]
fn transcode_paths_checked_and_poster_square() {
    let Some(cfg) = ffmpeg_cfg("transcode_paths_checked_and_poster_square") else {
        return;
    };
    let rt = runtime();
    let (input, out) = job_with_input("sar-poster", &video_fixture("sar.mp4"));
    let p = rt.block_on(probe(&cfg, &input)).unwrap();
    let mut escape = out.clone().into_os_string();
    escape.push("/../../escape");
    let (code, detail) = rt
        .block_on(transcode(&cfg, &input, Path::new(&escape), &p, &ladder(&p)))
        .unwrap_err();
    assert_eq!(code, FailCode::Internal);
    assert!(detail.contains("not a normal path"), "{detail}");
    rt.block_on(transcode(&cfg, &input, &out, &p, &ladder(&p)))
        .unwrap();
    let poster = image::open(out.join("poster.jpg")).unwrap();
    assert_eq!(
        (poster.width(), poster.height()),
        (360, 320),
        "180x320 at 2:1 shown as 360x320"
    );
}
