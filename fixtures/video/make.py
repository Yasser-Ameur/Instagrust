"""Writes the video fixtures of this folder and the ffprobe JSON captured from them.

Needs ffmpeg and ffprobe on PATH. Run from the repository root: python3 fixtures/video/make.py
"""

import pathlib
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
X264 = ["-c:v", "libx264", "-preset", "veryfast", "-crf", "45", "-pix_fmt", "yuv420p"]
AAC = ["-c:a", "aac", "-b:a", "24k", "-ac", "1"]


def ffmpeg(*args):
    subprocess.run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-y", *args], check=True)


def video(size, seconds, rate=10):
    return ["-f", "lavfi", "-i", f"testsrc2=s={size}:r={rate}:d={seconds}"]


def tone(seconds):
    return ["-f", "lavfi", "-i", f"sine=frequency=440:sample_rate=8000:duration={seconds}"]


def main():
    out = lambda name: str(HERE / name)

    # A vertical clip with audio, exactly 360 px on its short side.
    ffmpeg(*video("360x640", 2), *tone(2), *X264, *AAC, "-shortest", out("vertical_audio.mp4"))
    # A vertical clip without audio, under 360 px on its short side.
    ffmpeg(*video("240x426", 2), *X264, out("no_audio.mp4"))
    # A horizontal clip, which a reel refuses.
    ffmpeg(*video("320x180", 2), *X264, out("horizontal.mp4"))
    # A horizontal encode carrying a 90 degree display rotation, so it plays vertical.
    tmp = HERE / "tmp-rotate.mp4"
    ffmpeg(*video("640x360", 2), *X264, str(tmp))
    ffmpeg("-display_rotation", "90", "-i", str(tmp), "-c", "copy", out("rotated.mp4"))
    tmp.unlink()
    # A 4:4:4 pixel format in Matroska, which H.264 Main and High cannot carry.
    ffmpeg(*video("240x426", 1), "-c:v", "libx264", "-preset", "veryfast", "-crf", "45",
           "-pix_fmt", "yuv444p", out("odd_pixfmt.mkv"))
    # A 10 bit 4:2:0 encode (H.264 High 10).
    ffmpeg(*video("240x426", 1), "-c:v", "libx264", "-preset", "veryfast", "-crf", "45",
           "-pix_fmt", "yuv420p10le", out("ten_bit.mkv"))
    # A 0.4 second clip, shorter than the 1 second poster seek.
    ffmpeg(*video("240x426", 0.4), *X264, out("short.mp4"))
    # An HLS playlist naming a segment over http, and a concat list naming a file outside the job.
    (HERE / "remote.m3u8").write_bytes(
        b"#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\nhttp://127.0.0.1:9/seg.ts\n#EXT-X-ENDLIST\n")
    (HERE / "concat.ffconcat").write_bytes(b"ffconcat version 1.0\nfile /etc/passwd\n")
    # 61 seconds, over the 60 second limit.
    ffmpeg(*video("32x32", 61, rate=1), *X264, out("too_long.mkv"))
    # 4,112 px wide, over the 4,096 px limit.
    ffmpeg(*video("4112x16", 0.2), *X264, out("too_large.mp4"))
    # One video stream and four audio streams: five streams, over the limit of four.
    ffmpeg(*video("32x32", 1), *tone(1), *tone(1), *tone(1), *tone(1),
           "-map", "0:v", "-map", "1:a", "-map", "2:a", "-map", "3:a", "-map", "4:a",
           *X264, *AAC, out("many_streams.mkv"))
    # Audio only, in an MP4 family container.
    ffmpeg(*tone(1), *AAC, out("audio_only.m4a"))
    # A container outside the allowlist.
    ffmpeg(*video("32x32", 1), "-c:v", "mpeg4", "-q:v", "20", out("bad_container.avi"))
    # A file that is not a video at all.
    (HERE / "not_a_video.bin").write_bytes(bytes(range(256)) * 4)

    extra()
    whitelist()
    write_probes(["vertical_audio.mp4", "no_audio.mp4", "horizontal.mp4", "rotated.mp4", "odd_pixfmt.mkv",
                  "too_long.mkv", "too_large.mp4", "many_streams.mkv", "audio_only.m4a", "bad_container.avi",
                  "ten_bit.mkv", "short.mp4"] + EXTRA)


EXTRA = ["metadata.mp4", "fast.mp4", "fps60.mp4", "sar.mp4"]


def extra():
    """The fixtures of the metadata, frame rate and pixel aspect checks."""
    out = lambda name: str(HERE / name)
    # Planted metadata: title, comment, location, creation time, an encoder tag, stream handler
    # names, a chapter (an MP4 text track, so a data stream) and a subtitle stream: four streams.
    srt = HERE / "tmp-sub.srt"
    srt.write_bytes(b"1\n00:00:00,000 --> 00:00:01,500\nPLANTED-SUBTITLE\n")
    meta = HERE / "tmp-meta.txt"
    meta.write_bytes(b";FFMETADATA1\ntitle=PLANTED-TITLE\ncomment=PLANTED-COMMENT\n"
                     b"location=+46.5191+006.5668/\ncreation_time=2020-01-02T03:04:05Z\n"
                     b"encoder=PLANTED-ENCODER\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1000\n"
                     b"title=PLANTED-CHAPTER\n")
    ffmpeg(*video("360x640", 2), *tone(2), "-i", str(srt), "-i", str(meta),
           "-map", "0:v", "-map", "1:a", "-map", "2:s", "-map_metadata", "3", "-map_chapters", "3",
           "-metadata:s:v", "handler_name=PLANTED-HANDLER", "-metadata:s:a", "handler_name=PLANTED-AUDIO",
           *X264, *AAC, "-c:s", "mov_text", "-shortest", out("metadata.mp4"))
    srt.unlink()
    meta.unlink()
    # 1,000 frames per second, over the 120 limit.
    ffmpeg(*video("64x112", 0.05, rate=1000), *X264, out("fast.mp4"))
    # 60 frames per second, which the renditions cap at 30.
    ffmpeg(*video("240x426", 1, rate=60), *X264, out("fps60.mp4"))
    # Pixels twice as wide as tall: stored 180x320, shown 360x320.
    ffmpeg(*video("180x320", 1), "-vf", "setsar=2/1", *X264, out("sar.mp4"))


def whitelist():
    """Containers outside the demuxer whitelist, and an MP4 cut before its index."""
    out = lambda name: str(HERE / name)
    ffmpeg(*video("32x32", 1), "-c:v", "flv1", out("bad_container.flv"))
    ffmpeg(*video("32x32", 1), *X264, "-f", "mpegts", out("bad_container.ts"))
    ffmpeg(*video("32x32", 0.3), out("bad_container.gif"))
    whole = (HERE / "vertical_audio.mp4").read_bytes()
    (HERE / "truncated.mp4").write_bytes(whole[: len(whole) * 6 // 10])


def write_probes(names):
    probe_dir = HERE / "probe"
    probe_dir.mkdir(exist_ok=True)
    for name in names:
        result = subprocess.run(
            ["ffprobe", "-v", "error", "-print_format", "json", "-show_format", "-show_streams",
             "-protocol_whitelist", "file", name],
            cwd=HERE, check=True, capture_output=True)
        (probe_dir / (name.rsplit(".", 1)[0] + ".json")).write_bytes(result.stdout.replace(b"\r\n", b"\n"))


if __name__ == "__main__":
    # `make.py extra` writes only the fixtures added for the metadata, frame rate and pixel aspect
    # checks, leaving the committed bytes of the others alone.
    if sys.argv[1:] == ["extra"]:
        extra()
        write_probes(EXTRA)
    elif sys.argv[1:] == ["whitelist"]:
        whitelist()
    else:
        main()
