# Image fixtures

Every file here except `12mp.jpg`, `request.json` and this README is written by one command, run from the
repository root with FFmpeg 9.1 on PATH:

```
python3 fixtures/images/make.py
```

The script calls `ffmpeg -hide_banner -loglevel error -y` for the JPEG and WebP encodes and writes
the PNG, GIF and byte level changes itself, with the Python standard library. Some encodes do not
give identical bytes from run to run, so the committed files are the reference the tests expect.

| File | What it is | How the script makes it |
|---|---|---|
| `landscape.jpg` | 1200x800 gradient, wide enough for the widths 1080, 640 and 320 | `ffmpeg -f lavfi -i gradients=s=1200x800:seed=7 -frames:v 1 -q:v 6 landscape.jpg` |
| `small.png` | 160x120 RGBA, narrower than every width | written row by row and deflated with `zlib` |
| `alpha.png` | 64x32 RGBA, left half fully transparent black, right half opaque red | written row by row and deflated with `zlib` |
| `bad_crc.png` | `small.png` with one bit of its IDAT CRC flipped | byte edit of `small.png` |
| `bomb.png` | header claiming 100000x100000 RGB over 4 KiB of zeros | PNG chunks written by hand with valid CRCs |
| `bomb_64mp.png` | header claiming 8000x8000 (64 MP, over the 50 MP cap but inside the decoder's own 512 MiB allocation limit) over 4 KiB of zeros | as above |
| `bomb.jpg` | a real 16x16 JPEG whose SOF0 claims 65000x65000 | `ffmpeg -f lavfi -i color=gray:s=16x16 -frames:v 1`, application segments dropped, SOF0 size patched |
| `orient6_gps.jpg` | 64x32, red left half and blue right half, with Exif orientation 6, a GPS position, an Exif thumbnail (a second 8x8 JPEG), an `ICC_PROFILE` APP2 segment and a comment | `ffmpeg -f lavfi -i "color=red:s=32x32[a];color=blue:s=32x32[b];[a][b]hstack" -frames:v 1 -q:v 2`, application segments dropped, then the Exif APP1, the APP2 and a COM segment inserted after SOI |
| `truncated.jpg` | the first 60 percent of a 320x240 gradient JPEG, cut inside its entropy coded data | `ffmpeg -f lavfi -i gradients=s=320x240:seed=3 -frames:v 1 -q:v 4`, then truncated |
| `wrong_magic.jpg` | plain text under a `.jpg` name | written directly |
| `tiny.gif` | a real 1x1 GIF, a format outside the allowlist | 43 bytes written directly |
| `still.webp` | 64x48 still WebP | `ffmpeg -f lavfi -i gradients=s=64x48:seed=5 -frames:v 1 -c:v libwebp still.webp` |
| `animated.webp` | three frame animated WebP, which the worker refuses | `ffmpeg -f lavfi -i testsrc=s=16x16:r=10:d=0.3 -c:v libwebp_anim -loop 0 animated.webp` |
| `rgba16_7071.png` | header claiming 7071x7071 RGBA at 16 bits over 4 KiB of zeros: under the pixel cap, over the memory budget | PNG chunks written by hand; `python3 fixtures/images/make.py extra` writes only this and the next |
| `iccp_bomb.png` | a real 16x16 RGB PNG with an iCCP chunk inflating to 20 MiB | as above |
| `request.json` | the demo request of `media-worker-test`; its output folder is under the ignored `target/` | written by hand |

`12mp.jpg` is committed: it is the input of `sn-bench media image --file fixtures/images/12mp.jpg` (4000x3000, about 2 MB, a synthetic test pattern). It was made once with FFmpeg and no script is kept, because the file is small enough to commit:

```
ffmpeg -f lavfi -i "testsrc2=size=4000x3000:rate=1:duration=1,noise=all_seed=7:alls=10:allf=t" -frames:v 1 -q:v 4 -fflags +bitexact -flags +bitexact -map_metadata -1 12mp.jpg
```

The matching 12 megapixel PNG is not committed: the ignored test `crates/sn-media/tests/bench.rs` writes both files into Cargo's scratch directory at each run.
