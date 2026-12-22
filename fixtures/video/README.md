# Video fixtures

Every file here except this README is written by one command, run from the repository root with
FFmpeg 9.1 and ffprobe on PATH:

```
python3 fixtures/video/make.py
```

The script calls `ffmpeg -hide_banner -loglevel error -y`. Video comes from
`-f lavfi -i testsrc2=s=<size>:r=<rate>:d=<seconds>` (rate 10 unless noted), audio from
`-f lavfi -i sine=frequency=440:sample_rate=8000:duration=<seconds>`. H.264 is
`-c:v libx264 -preset veryfast -crf 45 -pix_fmt yuv420p` unless noted, AAC is
`-c:a aac -b:a 24k -ac 1`.

| File | What it is | Encode |
|---|---|---|
| `vertical_audio.mp4` | 360x640, 2 s, with audio: exactly the 360 rung | testsrc2 360x640 2 s, sine 2 s, `-shortest` |
| `no_audio.mp4` | 240x426, 2 s, no audio: one `src` rung | testsrc2 240x426 2 s |
| `horizontal.mp4` | 320x180, 2 s: a reel refuses it | testsrc2 320x180 2 s |
| `rotated.mp4` | stored 640x360 with a 90 degree display rotation, so shown vertical | testsrc2 640x360 2 s, then `ffmpeg -display_rotation 90 -i tmp.mp4 -c copy rotated.mp4` |
| `odd_pixfmt.mkv` | 240x426, 1 s, 4:4:4 pixel format in Matroska | testsrc2 240x426 1 s, `-c:v libx264 -preset veryfast -crf 45 -pix_fmt yuv444p` |
| `ten_bit.mkv` | 240x426, 1 s, 10 bit 4:2:0 (H.264 High 10) in Matroska | testsrc2 240x426 1 s, `-c:v libx264 -preset veryfast -crf 45 -pix_fmt yuv420p10le` |
| `short.mp4` | 240x426, 0.4 s: shorter than the 1 s poster seek | testsrc2 240x426 0.4 s |
| `remote.m3u8` | an HLS playlist whose one segment is `http://127.0.0.1:9/seg.ts` | written directly |
| `concat.ffconcat` | an ffconcat list naming `/etc/passwd` | written directly |
| `too_long.mkv` | 32x32, 61 s at 1 frame per second: over 60 s | testsrc2 32x32 rate 1 61 s |
| `too_large.mp4` | 4112x16: wider than 4096 | testsrc2 4112x16 0.2 s |
| `many_streams.mkv` | one video and four audio streams: five streams | testsrc2 32x32 1 s and four sine inputs, each mapped |
| `audio_only.m4a` | AAC only: no video stream | sine 1 s |
| `bad_container.avi` | MPEG-4 Part 2 in AVI: container outside the allowlist | testsrc2 32x32 1 s, `-c:v mpeg4 -q:v 20` |
| `not_a_video.bin` | the bytes 0 to 255 four times | written directly |
| `metadata.mp4` | 360x640, 2 s, with planted title, comment, location, creation time, encoder tag, handler names, a chapter (an MP4 text track, so a data stream) and a mov_text subtitle: four streams | testsrc2 and sine, an SRT and an FFMETADATA file written by the script, `-map_metadata 3 -map_chapters 3 -metadata:s:v handler_name=PLANTED-HANDLER -metadata:s:a handler_name=PLANTED-AUDIO -c:s mov_text`; `python3 fixtures/video/make.py extra` writes only this and the next three with their JSON |
| `fast.mp4` | 64x112, 0.05 s at 1,000 frames per second | testsrc2 rate 1000 |
| `fps60.mp4` | 240x426, 1 s at 60 frames per second | testsrc2 rate 60 |
| `sar.mp4` | stored 180x320 with a sample aspect ratio of 2:1 | testsrc2 180x320 1 s, `-vf setsar=2/1` |
| `bad_container.flv`, `bad_container.ts`, `bad_container.gif` | FLV, MPEG-TS and GIF: refused by FFmpeg's demuxer whitelist | testsrc2 32x32, `-c:v flv1`, H.264 in `-f mpegts`, and the GIF encoder; `python3 fixtures/video/make.py whitelist` writes only these and the next |
| `truncated.mp4` | the first 60 percent of `vertical_audio.mp4`: its index (`moov`) is cut off | byte copy |
| `probe/<name>.json` | ffprobe's output for each video above | `ffprobe -v error -print_format json -show_format -show_streams -protocol_whitelist file <file>`, run inside this folder, line endings LF |
| `30s_1080x1920.mp4` | 1080x1920, 30 fps, 30 s, H.264 High with 64 kbit/s AAC mono (about 2.4 MB), the input of the video benchmark | made once, no script kept: `ffmpeg -f lavfi -i "testsrc=size=1080x1920:rate=30:duration=30,noise=all_seed=7:alls=2:allf=t"` and a 440 Hz sine, `-c:v libx264 -preset veryfast -crf 16 -x264-params threads=1:lookahead-threads=1 -filter_threads 1 -movflags +faststart -fflags +bitexact -flags +bitexact -map_metadata -1 -shortest` |
