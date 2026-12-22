"""Fills a demo copy of the app with content that looks like a real network.

It creates about 12 users with avatars, 40 photo posts of varied shapes (some are carousels) with
captions, 6 short reels, stories, follows, likes and comments. Everything goes through the app's
own HTTP API, the way a browser would send it; nothing is written to the database directly.

The pictures and videos are generated on the spot with ffmpeg from lavfi sources only: gradients,
perlin noise, cellular patterns, a mandelbrot set and geq expressions for skies, water, city
lights and close up textures, then graded with blur, vignette and grain. Nothing is downloaded and
nothing generated is kept in the repository: it is written under --work (default
./seed-demo-media) and may be deleted at once.

With --media-dir the pictures are real ones instead: the folder holds manifest.json and the files it
names (post-NN.jpg, avatar-NN.jpg, story-NN.jpg). Each manifest entry has a file name, a width, a
height, a caption and the username it belongs to; the accounts are the viewer (a made up person with
a name, a bio and a picture cropped from one of the photos) and every username the manifest names.
The pictures are read from there and never copied into the repository. Each reel is made from a story
picture or a portrait photo of its author: a 6 to 12 second H.264 clip with a slow zoom or pan, a
little hand shake and a quiet room tone, written under --work like every other generated file.

With --chat (and --media-dir) the viewer also talks with two of the accounts: signing up in the same
browser session registers its device, then text, a photo and a voice note are sent through the app's
own screens. The chat keys are browser keys that cannot be exported, so those browsers keep a profile
folder each under --work/profiles; a screenshot run opens the viewer's folder
(profiles/sam.rivera) with a persistent browser context to see the same chats.

The script only runs against a database whose name starts with sn_demo or sn_look. Name it with
--database; the running server must be the one that uses that database. The script has no database
driver, so it cannot check that for you: it checks the name and refuses anything else.

Account creation is the one step the HTTP API cannot do without the browser: the password and the
keys are made in the page's own code. Signing up therefore drives the real sign up page of the app
with Playwright, which is imported only for that step (pip install playwright, then
python -m playwright install chromium). Everything else uses the standard library only.

Usage:
  py scripts/seed_demo_content.py --database sn_look_demo --origin http://localhost:6200 \\
      --ffmpeg "C:/path/to/ffmpeg/bin" [--work DIR] [--users 12] [--posts 40] [--reels 6] [--media-dir DIR] [--chat]
  py scripts/seed_demo_content.py --render-only --ffmpeg ... --work DIR   (pictures only)

The password of every demo account is printed nowhere; it is the constant DEMO_PASSWORD below, a
test value for throwaway demo databases.
"""

from __future__ import annotations

import argparse
import json
import os
import random
import re
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

DEMO_PASSWORD = "look-demo-passphrase-2026"
ALLOWED_PREFIXES = ("sn_demo", "sn_look")

# The account the screens are looked at as: a person with a name, a bio and a picture, like the others.
VIEWER = "sam.rivera"
# The two accounts the viewer talks with when --chat is given.
CHAT_PARTNERS = ("marco_r", "ada.lake")

NAMES = [
    VIEWER, "ada.lake", "marco_r", "sana.k", "jonas", "mira.sol", "theo_w",
    "ines.b", "leo.park", "noor.d", "kai.m", "elia_s", "yuki.t", "ravi.n",
]

# A display name and a short bio for every account, so a profile and the suggestion list read like
# people. A name the table does not know gets its username as the display name and no bio.
PROFILES = {
    VIEWER: ("Sam Rivera", "Weekend hikes, small cameras and slow mornings."),
    "ada.lake": ("Ada Lake", "Lake mornings and long exposures."),
    "marco_r": ("Marco Rinaldi", "Bookshops, bicycles, espresso."),
    "sana.k": ("Sana Khalil", "Street food and where to find it."),
    "jonas": ("Jonas Weber", "Ridge trails. Back before dark."),
    "mira.sol": ("Mira Solano", "Light, windows and slow coffee."),
    "theo_w": ("Theo Walsh", "Film grain and city nights."),
    "ines.b": ("Ines Barros", "Illustrator. Sketchbook always open."),
    "leo.park": ("Leo Park", "Running, ramen and rooftops."),
    "noor.d": ("Noor Darwish", "Interiors, plants, afternoon sun."),
    "kai.m": ("Kai Moana", "Salt water and early starts."),
    "elia_s": ("Elia Santos", "Small town, big sky."),
    "yuki.t": ("Yuki Tanaka", "Quiet corners of busy cities."),
    "ravi.n": ("Ravi Nair", "Chai, trains and notebooks."),
    "lena.fr": ("Lena Fischer", "Ceramics and the odd mountain."),
    "noa.w": ("Noa Weiss", "Gardens, markets, bad puns."),
    "omar.d": ("Omar Dahan", "Photographer. Mostly at dusk."),
    "tomas.l": ("Tomas Lindgren", "Fjords, ferries and fika."),
}


def profile_of(name: str) -> tuple[str, str]:
    return PROFILES.get(name, (name, ""))


CAPTIONS = [
    "Last light over the ridge.",
    "Three from the lake, the middle one is my favourite.",
    "Quiet morning. Coffee, fog and not a single plan for the day. The kind of start you want more "
    "of, and a caption long enough that it has to be cut short after two lines on a phone.",
    "Golden hour never gets old.",
    "Found this on the way home.",
    "Sunday reset.",
    "New colours, same hills.",
    "Slow walk, long shadows. Back to the trailhead before dark, tired legs and a very good dinner "
    "waiting. Worth every step of the climb up and the long way down through the pines.",
    "",
    "Dusk.",
    "City never sleeps, and neither do I.",
    "Up close.",
    "Where the river meets the sea.",
    "Blue hour from the roof.",
    "Salt, wind and nothing else.",
    "Forty minutes of patience for this one frame.",
    "Moss on everything.",
    "A little weekend detour.",
]

COMMENTS = [
    "Love this", "The colours!", "Where is this?", "Took me a second, then wow", "Beautiful light",
    "Saving this one for later", "That sky", "Okay, this is the one", "Needed this today",
    "Frame it", "The second one is unreal", "How early did you get up for this?",
]

REEL_CAPTIONS = [
    "Rain on the glass, thirty seconds of calm.",
    "Slow drift over the water.",
    "Neon after midnight.",
    "Warm light, slow day. Two takes, one keeper, and a lot of walking back and forth.",
    "Clouds do the work.",
    "Soft focus afternoon.",
]

SIZES = [(1080, 1350), (1080, 1080), (1080, 608), (1080, 566), (1080, 1350), (1080, 810), (1080, 1440)]
RECIPES = ["dusk", "water", "city", "macro", "fractal", "nebula"]


def check_database(name: str) -> str:
    """The guard: only a database named sn_demo* or sn_look* may be filled."""
    if not re.fullmatch(r"[a-z0-9_]+", name or "") or not name.startswith(ALLOWED_PREFIXES):
        raise SystemExit("refusing to run: --database must start with sn_demo or sn_look")
    return name


# ---------------------------------------------------------------------------------------------
# Picture and video generation (ffmpeg, lavfi sources only)
# ---------------------------------------------------------------------------------------------

PALETTES = [
    # sky top, sky bottom, sun, hills far to near
    ((20, 24, 70), (250, 140, 90), (255, 220, 150), [(120, 70, 110), (70, 40, 90), (30, 20, 50)]),
    ((70, 140, 210), (210, 235, 250), (255, 255, 240), [(90, 150, 130), (50, 110, 90), (25, 70, 60)]),
    ((250, 190, 120), (255, 120, 90), (255, 245, 200), [(190, 90, 80), (120, 50, 70), (55, 25, 50)]),
    ((10, 30, 40), (40, 110, 120), (200, 255, 240), [(30, 80, 90), (15, 55, 65), (6, 30, 38)]),
    ((240, 210, 220), (250, 170, 150), (255, 250, 235), [(200, 130, 140), (150, 90, 110), (90, 55, 80)]),
    ((30, 20, 60), (140, 60, 120), (255, 200, 120), [(80, 40, 100), (45, 25, 70), (15, 10, 35)]),
    ((130, 190, 160), (240, 240, 190), (255, 255, 255), [(120, 170, 110), (70, 125, 80), (35, 85, 55)]),
    ((50, 60, 80), (160, 170, 190), (230, 235, 245), [(110, 120, 140), (75, 85, 105), (40, 48, 65)]),
]

# Curves per texture seed for the close ups: dark, mid and light of each channel.
TONES = [
    ("0/0.04 0.5/0.30 1/0.85", "0/0.10 0.5/0.62 1/1", "0/0.03 0.5/0.18 1/0.55"),
    ("0/0.10 0.5/0.70 1/1", "0/0.04 0.5/0.28 1/0.80", "0/0.03 0.5/0.20 1/0.60"),
    ("0/0.02 0.5/0.22 1/0.65", "0/0.05 0.5/0.40 1/0.90", "0/0.12 0.5/0.62 1/1"),
    ("0/0.12 0.5/0.62 1/1", "0/0.06 0.5/0.36 1/0.85", "0/0.02 0.5/0.16 1/0.50"),
]


def mix(a: float, b: float, t: str) -> str:
    return f"({a}+({b}-{a})*{t})"


def sky_geq(seed: int, rnd: random.Random) -> str:
    """A geq filter drawing sky, sun glow and three layers of hills."""
    top, bot, sun, hills = PALETTES[seed % len(PALETTES)]
    sx, sy = rnd.uniform(0.2, 0.8), rnd.uniform(0.25, 0.5)
    sr = rnd.uniform(0.04, 0.08)
    params = [
        (rnd.uniform(0.03, 0.07), rnd.uniform(0.01, 0.03), rnd.uniform(2, 5), rnd.uniform(7, 13),
         rnd.uniform(0, 6.28), rnd.uniform(0, 6.28))
        for _ in hills
    ]
    base = [0.55, 0.68, 0.82]
    chans = []
    for c in range(3):
        e = mix(top[c], bot[c], "pow(Y/H,0.8)")
        d = f"hypot(X/W-{sx:.3f},(Y/H-{sy:.3f})*H/W)"
        glow = f"exp(-pow({d}/0.24,2))"
        e = f"({e}+({sun[c]}-{e})*0.55*{glow})"
        e = f"if(lt({d},{sr:.3f}),{sun[c]},{e})"
        for i, col in enumerate(hills):
            a1, a2, f1, f2, p1, p2 = params[i]
            hh = f"({base[i]}+{a1:.3f}*sin({f1:.2f}*X/W+{p1:.2f})+{a2:.3f}*sin({f2:.2f}*X/W+{p2:.2f}))"
            shade = f"{col[c]}*(1-0.25*(Y/H-{base[i]}))"
            e = f"if(gt(Y/H,{hh}),{shade},{e})"
        chans.append(f"clip({e},0,255)")
    return f"geq=r='{chans[0]}':g='{chans[1]}':b='{chans[2]}'"


GRADE = "vignette=PI/4.2,eq=saturation=1.12:contrast=1.04,noise=alls=9:allf=t+u"


def perlin(size: str, octaves: int, persistence: float, xs: float, ys: float, seed: int, rate: int = 1,
           ts: float = 1.0) -> str:
    """Seeded perlin noise as a lavfi input; the scales are frequencies, so larger is finer."""
    return (f"perlin=size={size}:rate={rate}:octaves={octaves}:persistence={persistence}:xscale={xs:.3f}:"
            f"yscale={ys:.3f}:tscale={ts:.3f}:random_mode=seed:random_seed={seed}")


def filter_for(recipe: str, seed: int, w: int, h: int) -> tuple[list[str], str]:
    """The lavfi inputs and the filter graph of one picture."""
    rnd = random.Random(seed * 7919 + 13)
    size = f"{w}x{h}"
    if recipe == "dusk":
        inputs = [f"color=c=black:s={size}:d=1,format=gbrp",
                  perlin(size, 7, 0.6, rnd.uniform(1.5, 2.5), rnd.uniform(3.0, 4.5), seed)]
        graph = (f"[0:v]{sky_geq(seed, rnd)},format=gbrp[sc];[1:v]format=gbrp,eq=contrast=2.6[cl];"
                 f"[sc][cl]blend=all_mode=softlight:all_opacity=0.9,gblur=sigma=0.8,{GRADE}")
    elif recipe == "water":
        inputs = [f"color=c=black:s={size}:d=1,format=gbrp", perlin(size, 5, 0.5, 0.8, 14.0, seed)]
        top, bot, sun, _ = PALETTES[seed % len(PALETTES)]
        hz = rnd.uniform(0.38, 0.5)
        chans = []
        for c in range(3):
            sky = mix(top[c], bot[c], f"pow(Y/(H*{hz:.2f}),0.9)")
            wat = mix(bot[c] * 0.55, top[c] * 0.35, f"((Y/H-{hz:.2f})/(1-{hz:.2f}))")
            glint = f"(exp(-pow((X/W-0.5)/0.12,2))*{sun[c]}*0.5*(1-(Y/H-{hz:.2f})))"
            chans.append(f"clip(if(lt(Y/H,{hz:.2f}),{sky},{wat}+{glint}),0,255)")
        graph = (f"[0:v]geq=r='{chans[0]}':g='{chans[1]}':b='{chans[2]}',format=gbrp[sc];[1:v]format=gbrp,eq=contrast=3.0[rp];"
                 f"[sc][rp]blend=all_mode=overlay:all_opacity=0.8,gblur=sigma=0.7,{GRADE}")
    elif recipe == "city":
        inputs = [f"color=c=black:s={size}:d=1,format=gbrp"]
        bw = rnd.choice([70, 90, 110])
        chans = []
        palette = [(255, 200, 120), (255, 150, 90), (160, 200, 255)][seed % 3]
        for c in range(3):
            sky = mix(8 + c * 2, 70 + (seed % 3) * 20 - c * 8, "pow(Y/H,1.6)")
            bh = f"(0.28+0.5*mod(abs(sin(floor(X/{bw})*12.9898+{seed})*43758.5453),1))"
            lit = f"lt(mod(abs(sin(floor(X/9)*91.3+floor(Y/14)*47.7+{seed})*43758.5),1),0.30)"
            win = f"if({lit},{palette[c]}*(0.5+0.5*mod(abs(sin(floor(X/9)*3.1+floor(Y/14)*5.7)*999),1)),{8 + c * 3})"
            chans.append(f"clip(if(gt(Y/H,1-{bh}),{win},{sky}),0,255)")
        graph = (f"[0:v]geq=r='{chans[0]}':g='{chans[1]}':b='{chans[2]}',format=gbrp,split[a][b];"
                 f"[b]gblur=sigma=16[bl];[a][bl]blend=all_mode=screen:all_opacity=0.9,{GRADE}")
    elif recipe == "macro":
        tone = TONES[seed % len(TONES)]
        inputs = [perlin(size, 8, 0.62, rnd.uniform(7, 12), rnd.uniform(7, 12), seed),
                  f"color=c=white:s={size}:d=1"]
        graph = (f"[0:v]format=gbrp,eq=contrast=2.4,curves=r='{tone[0]}':g='{tone[1]}':b='{tone[2]}',split[s][t];"
                 f"[t]gblur=sigma=14[bl];"
                 f"[1:v]geq=lum='255*clip(pow(hypot(X/W-0.5,Y/H-0.5)*1.9,2.2),0,1)',format=gray[mk];"
                 f"[s][bl][mk]maskedmerge,unsharp=5:5:0.8,{GRADE}")
    elif recipe == "fractal":
        zoom = rnd.choice([0.004, 0.0025, 0.0016])
        cx = rnd.choice([-0.7436, -0.7453, -0.1011])
        cy = rnd.choice([0.1318, 0.1127, 0.9563])
        inputs = [f"mandelbrot=size={size}:rate=1:start_x={cx}:start_y={cy}:start_scale={zoom}:end_scale={zoom}:"
                  f"maxiter=400:inner=convergence"]
        graph = f"[0:v]format=gbrp,hue=h={(seed * 37) % 360}:s=0.75,eq=gamma=1.1:brightness=-0.04,gblur=sigma=0.8,{GRADE}"
    else:  # nebula
        tone = TONES[(seed + 1) % len(TONES)]
        cell = 12
        inputs = [perlin(size, 6, 0.7, 1.4, 1.4, seed),
                  f"life=size={w // cell}x{h // cell}:rate=1:ratio=0.08:life_color=white:death_color=black:"
                  f"random_seed={seed}:stitch=1"]
        graph = (f"[0:v]format=gbrp,eq=contrast=2.8,curves=r='{tone[0]}':g='{tone[1]}':b='{tone[2]}'[bg];"
                 f"[1:v]scale={w}:{h}:flags=bicubic,format=gbrp,gblur=sigma=9[dots];"
                 f"[bg][dots]blend=all_mode=screen:all_opacity=0.9,{GRADE}")
    return inputs, graph


def run_ffmpeg(ffmpeg: Path, args: list[str]) -> None:
    done = subprocess.run([str(ffmpeg), "-y", "-v", "error", *args], capture_output=True)
    if done.returncode != 0:
        raise RuntimeError("ffmpeg failed: " + done.stderr.decode(errors="replace")[:300])


def ffmpeg_exe(folder: str) -> Path:
    p = Path(folder)
    for name in ("ffmpeg.exe", "ffmpeg"):
        if (p / name).exists():
            return p / name
    raise SystemExit("ffmpeg not found in --ffmpeg (a folder holding ffmpeg)")


def render_still(ffmpeg: Path, recipe: str, seed: int, w: int, h: int, out: Path) -> Path:
    inputs, graph = filter_for(recipe, seed, w, h)
    args: list[str] = []
    for i in inputs:
        args += ["-f", "lavfi", "-i", i]
    args += ["-filter_complex", graph, "-frames:v", "1", "-q:v", "3", str(out)]
    run_ffmpeg(ffmpeg, args)
    return out


def render_reel(ffmpeg: Path, seed: int, out: Path, seconds: int = 6) -> Path:
    """A vertical 720 x 1280 clip: drifting perlin clouds over a graded sky with a sun that moves."""
    w, h = 720, 1280
    top, bot, sun, _ = PALETTES[seed % len(PALETTES)]
    chans = []
    for c in range(3):
        e = mix(top[c], bot[c], "pow(Y/H,0.9)")
        d = f"hypot(X/W-(0.25+0.5*T/{seconds}),(Y/H-0.42)*H/W)"
        e = f"({e}+({sun[c]}-{e})*0.7*exp(-pow({d}/0.2,2)))"
        chans.append(f"clip({e},0,255)")
    inputs = [
        f"color=c=black:s={w}x{h}:r=24:d={seconds},format=gbrp",
        perlin(f"{w}x{h}", 6, 0.6, 1.8, 3.4, seed, rate=24, ts=0.4),
    ]
    graph = (f"[0:v]geq=r='{chans[0]}':g='{chans[1]}':b='{chans[2]}',format=gbrp[sc];[1:v]format=gbrp,eq=contrast=2.6[cl];"
             f"[sc][cl]blend=all_mode=softlight:all_opacity=0.9,{GRADE},format=yuv420p")
    args: list[str] = []
    for i in inputs:
        args += ["-f", "lavfi", "-i", i]
    args += ["-filter_complex", graph, "-t", str(seconds), "-r", "24", "-c:v", "libx264", "-preset", "veryfast",
             "-crf", "23", "-pix_fmt", "yuv420p", "-movflags", "+faststart", "-an", str(out)]
    run_ffmpeg(ffmpeg, args)
    return out


def reel_seconds(i: int) -> int:
    """The length of the i-th photo reel: 6 to 12 seconds, varied."""
    return 6 + (i * 5) % 7


def reel_motion(i: int, frames: int) -> tuple[str, str, str]:
    """The zoompan z, x and y of a reel: zoom in, zoom out, pan one way, pan the other, each with a
    slow hand shake so the clip does not read as a rendered move."""
    last = frames - 1
    shake_x = "sin(on/41)*10"
    shake_y = "cos(on/53)*8"
    centre_x = "iw/2-(iw/zoom/2)"
    centre_y = "ih/2-(ih/zoom/2)"
    kind = i % 4
    if kind == 0:
        return "min(1+0.0009*on,1.3)", f"{centre_x}+{shake_x}", f"{centre_y}+{shake_y}"
    if kind == 1:
        return "max(1.3-0.0009*on,1.0)", f"{centre_x}+{shake_x}", f"{centre_y}+{shake_y}"
    pan = f"(iw-iw/zoom)*on/{last}" if kind == 2 else f"(iw-iw/zoom)*(1-on/{last})"
    return "1.18", f"{pan}+{shake_x}", f"{centre_y}+{shake_y}"


def render_photo_reel(ffmpeg: Path, src: Path, i: int, out: Path) -> Path:
    """A vertical 720 x 1280 phone style clip of a real picture: the picture cropped to 9:16, a slow
    zoom or pan with a little shake and grain, and a quiet brown noise as room tone."""
    seconds = reel_seconds(i)
    fps = 30
    frames = seconds * fps
    z, x, y = reel_motion(i, frames)
    graph = (f"crop=w='min(iw,ih*9/16)':h='min(ih,iw*16/9)',scale=1440:2560:flags=lanczos,"
             f"zoompan=z='{z}':x='{x}':y='{y}':d={frames}:s=720x1280:fps={fps},"
             f"eq=saturation=1.04:contrast=1.02,noise=alls=3:allf=t,format=yuv420p")
    args = ["-i", str(src), "-f", "lavfi", "-i", f"anoisesrc=color=brown:amplitude=0.02:sample_rate=44100:duration={seconds}",
            "-vf", graph, "-t", str(seconds), "-c:v", "libx264", "-preset", "veryfast", "-crf", "23",
            "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "64k", "-shortest", "-movflags", "+faststart", str(out)]
    run_ffmpeg(ffmpeg, args)
    return out


def crop_square(ffmpeg: Path, src: Path, out: Path, size: int = 512) -> Path:
    """The middle square of a picture, for an avatar the manifest does not hold."""
    run_ffmpeg(ffmpeg, ["-i", str(src), "-vf", f"crop='min(iw,ih)':'min(iw,ih)',scale={size}:{size}",
                        "-frames:v", "1", "-q:v", "3", str(out)])
    return out


# ---------------------------------------------------------------------------------------------
# The app's HTTP API
# ---------------------------------------------------------------------------------------------


class Api:
    """One signed in user: the session cookie header and the requests the browser would send."""

    def __init__(self, origin: str, cookie: str) -> None:
        self.origin = origin.rstrip("/")
        self.base = self.origin + "/api/v1"
        self.cookie = cookie

    def call(self, method: str, path: str, body: bytes | None = None, headers: dict | None = None):
        h = {"Origin": self.origin, "Cookie": self.cookie, **(headers or {})}
        req = urllib.request.Request(self.base + path, data=body, method=method, headers=h)
        try:
            with urllib.request.urlopen(req, timeout=60) as r:
                raw = r.read()
                return json.loads(raw) if raw else None
        except urllib.error.HTTPError as e:
            raise RuntimeError(f"{method} {path} -> {e.code} {e.read()[:160]!r}") from None

    def json(self, method: str, path: str, body: dict | None = None):
        return self.call(method, path, json.dumps(body or {}).encode(), {"Content-Type": "application/json"})

    def upload(self, file: Path, purpose: str, content_type: str):
        data = file.read_bytes()
        made = self.json("POST", "/uploads", {"purpose": purpose, "byte_size": len(data), "content_type": content_type})
        uid = made["upload_id"]
        offset = 0
        while offset < len(data):
            chunk = data[offset:offset + 1024 * 1024]
            self.call("PUT", f"/uploads/{uid}", chunk,
                      {"Upload-Offset": str(offset), "Content-Type": "application/octet-stream"})
            offset += len(chunk)
        media = self.json("POST", f"/uploads/{uid}/complete")["media"]
        for _ in range(240):
            if media["state"] == "ready":
                return media
            if media["state"] == "failed":
                raise RuntimeError(f"media failed: {media.get('failure')}")
            time.sleep(0.5)
            media = self.call("GET", f"/media/{media['id']}")
        raise RuntimeError("media did not become ready")


def playwright_api():
    try:
        from playwright.sync_api import sync_playwright  # the one non standard import, see the top
    except ImportError:
        raise SystemExit("signing up drives the sign up page: install playwright (see the top of this file)") from None
    return sync_playwright


def add_device(pg, origin: str) -> None:
    """Registers the page's browser as a chat device, through the devices screen."""
    pg.goto(origin + "/settings/devices")
    pg.wait_for_timeout(2500)
    pg.click("button:has-text('Add this browser')")
    pg.wait_for_selector("text=This browser is added as a device.", timeout=20000)


# The fake microphone gives the voice note something to record.
FAKE_MIC = ["--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream"]


def signup_all(pw, browser, origin: str, names: list[str], keep: tuple[str, ...] = (), profiles: Path | None = None):
    """Signs every name up through the real sign up page. Returns name -> (cookie header, user id) and
    the browser contexts of the names in `keep`, each with its browser registered as a chat device.
    The chat keys are non extractable browser keys, which a saved storage state cannot carry, so
    those contexts are persistent ones with a profile folder of their own under `profiles`: a later
    run opens the same folder and finds the keys, the device and the chats."""
    out: dict[str, tuple[str, str]] = {}
    kept: dict = {}
    for name in names:
        if name in keep and profiles is not None:
            ctx = pw.chromium.launch_persistent_context(
                str(profiles / name), headless=True, args=FAKE_MIC,
                viewport={"width": 1000, "height": 900}, permissions=["microphone"])
        else:
            ctx = browser.new_context(viewport={"width": 1000, "height": 900}, permissions=["microphone"])
        pg = ctx.new_page()
        pg.goto(origin + "/signup", wait_until="networkidle")
        pg.fill("#signup-username", name)
        pg.fill("#signup-password", DEMO_PASSWORD)
        pg.select_option("#signup-month", index=5)
        pg.fill("#signup-year", "1990")
        pg.check("#signup-terms")
        pg.click("button.su-submit")
        pg.wait_for_selector("ol.groups .g")
        key = "".join(e.inner_text() for e in pg.query_selector_all("ol.groups .g"))
        for i, inp in enumerate(pg.query_selector_all("input[id^=kit-check-]")):
            label = pg.inner_text(f"label[for=kit-check-{i}]")
            c = int(re.search(r"character (\d+)", label).group(1))
            g = int(re.search(r"Group (\d+)", label).group(1))
            inp.fill(key[(g - 1) * 4 + c - 1])
        pg.click("text=I saved my kit, continue")
        pg.wait_for_url(lambda url: not url.endswith("/signup"))
        me = ctx.request.get(origin + "/api/v1/me").json()
        cookie = "; ".join(f"{c['name']}={c['value']}" for c in ctx.cookies())
        out[name] = (cookie, me["user"]["id"])
        if name in keep:
            pg.wait_for_timeout(2000)
            add_device(pg, origin)
            kept[name] = (ctx, pg)
        else:
            ctx.close()
        print("signed up", name, flush=True)
    return out, kept


# ---------------------------------------------------------------------------------------------
# Chat: the viewer talks with two accounts, through the app's own screens
# ---------------------------------------------------------------------------------------------

# Who says what. "v" is the viewer, "p" the partner. A "photo" line names which kind of picture
# (a story picture of an account other than the partner) and a "voice" line is a short voice note.
CHAT_SCRIPTS = {
    "marco_r": [
        ("v", "text", "Did you ever find that bookshop you were telling me about?"),
        ("p", "text", "Yes! Tiny place behind the market. I will send you the name."),
        ("v", "voice", ""),
        ("p", "text", "Ha, got it. Saturday works for me."),
    ],
    "ada.lake": [
        ("v", "text", "Saw your lake photos this morning. That light is unreal."),
        ("p", "text", "Thank you! Up at 5:30 for it, worth every minute of lost sleep."),
        ("v", "photo", ""),
        ("p", "text", "Oh wow, where is that?"),
        ("v", "text", "Ridge above the town. Next time you come with me."),
        ("away", "", ""),
        ("p", "text", "Deal. I will bring the coffee."),
    ],
}


def chat_photo(media: dict, partner: str) -> Path:
    """A story picture of someone other than the partner, for the photo the viewer sends."""
    for e in media["story"]:
        if e["username"] != partner:
            return media["root"] / e["file"]
    return media["root"] / media["post"][0]["file"]


def understand(pg) -> None:
    """The first time a thread opens it shows the encryption statement behind one button."""
    btn = pg.locator("button:has-text('I understand')")
    try:
        btn.first.wait_for(timeout=6000)
        btn.first.click()
        pg.wait_for_timeout(1500)
    except Exception:  # noqa: BLE001 - already read, nothing to press
        pass


def say(pg, text: str) -> None:
    pg.wait_for_selector("#draft", timeout=30000)
    pg.fill("#draft", text)
    pg.click("button.send")
    pg.get_by_text(text).first.wait_for(timeout=30000)
    # The line shows at once and says "Sending" until the server has it; the next step waits for that.
    pg.wait_for_function("() => !document.body.innerText.includes('Sending')", timeout=30000)
    pg.wait_for_timeout(800)


def send_photo(pg, file: Path) -> None:
    pg.set_input_files("input[accept='image/*,video/*']", str(file))
    pg.wait_for_timeout(2500)
    keep = pg.locator("button:has-text('Send anyway')")
    if keep.count():
        keep.first.click()
    pg.wait_for_timeout(6000)


def send_voice(pg) -> None:
    pg.click("button[aria-label='Record a voice message']", timeout=8000)
    pg.wait_for_timeout(3500)
    pg.click("button[aria-label='Send voice message']", timeout=8000)
    pg.wait_for_timeout(5000)


def run_chat(origin: str, kept: dict, viewer: str, media: dict, work: Path) -> None:
    """Plays CHAT_SCRIPTS between the viewer's context and each partner's, then leaves the viewer on
    the home page with the security notice dismissed through its own Dismiss button."""
    _, vpg = kept[viewer]
    for partner in CHAT_PARTNERS:
        if partner not in kept:
            continue
        pctx, ppg = kept[partner]
        vpg.goto(f"{origin}/chat/new?to={partner}")
        vpg.wait_for_timeout(1500)
        vpg.click("form button[type=submit]")
        vpg.wait_for_url(re.compile(r".*/chat/[^/]+$"), timeout=30000)
        understand(vpg)
        opened = False
        for who, kind, text in CHAT_SCRIPTS[partner]:
            if who == "away":
                vpg.goto(origin + "/")
                vpg.wait_for_timeout(2000)
                continue
            if who == "p" and not opened:
                ppg.goto(origin + "/chat")
                ppg.wait_for_timeout(4000)
                accept = ppg.locator("button[aria-label^='Accept']")
                if accept.count():
                    accept.first.click()
                    ppg.wait_for_timeout(2500)
                ppg.locator("a.text").first.click()
                ppg.wait_for_selector("button:has-text('I understand'), #draft", timeout=30000)
                understand(ppg)
                opened = True
            page = vpg if who == "v" else ppg
            if kind == "text":
                say(page, text)
            elif kind == "photo":
                # Sent under a name a phone would give it.
                named = work / "IMG_2418.jpg"
                shutil.copyfile(chat_photo(media, partner), named)
                send_photo(page, named)
            else:
                send_voice(page)
            print("chat", partner, who, kind, flush=True)
        if vpg.url != origin + "/":
            vpg.goto(origin + "/")
            vpg.wait_for_timeout(2000)
    vpg.goto(origin + "/")
    vpg.wait_for_timeout(4000)
    dismiss = vpg.locator("button:has(.visually-hidden:text-is('Dismiss'))")
    if dismiss.count():
        dismiss.first.click()
        vpg.wait_for_timeout(500)
    print("chats played", flush=True)


# ---------------------------------------------------------------------------------------------
# The plan: who posts what. Pure, so the test can read it without a server.
# ---------------------------------------------------------------------------------------------


def load_media(folder: str) -> dict:
    """Reads the manifest of a media folder: the entries by kind, the file of each checked to exist."""
    root = Path(folder)
    try:
        entries = json.loads((root / "manifest.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        raise SystemExit("--media-dir needs a folder holding a readable manifest.json") from None
    out: dict = {"root": root, "post": [], "avatar": [], "story": []}
    for e in entries:
        kind = e.get("kind", "post")
        if kind not in out or not (root / e["file"]).is_file():
            raise SystemExit(f"manifest names a missing file or an unknown kind: {e.get('file')}")
        out[kind].append(e)
    if not out["post"]:
        raise SystemExit("the manifest holds no post")
    return out


def plan_from_media(media: dict, reels: int, seed: int = 7) -> dict:
    """The plan of a real picture folder: every picture is a post, avatar or story of its username."""
    rnd = random.Random(seed)
    names = [VIEWER] + sorted({e["username"] for e in media["post"] + media["avatar"] + media["story"]} - {VIEWER})
    others = names[1:]
    post_plan = [{"author": e["username"], "caption": e["caption"], "size": (e["width"], e["height"]),
                  "file": e["file"], "slides": [{"file": e["file"]}]} for e in media["post"]]
    rnd.shuffle(post_plan)
    reel_plan = [reel_from_media(media, others[(i * 3) % len(others)], i) for i in range(reels)]
    story_plan = [{"author": e["username"], "slides": 1, "file": e["file"]} for e in media["story"]]
    return {"names": names, "posts": post_plan, "reels": reel_plan, "stories": story_plan,
            "follows": follow_plan(names, rnd)}


def reel_from_media(media: dict, author: str, i: int) -> dict:
    """One reel of a real picture folder: a story picture of the author, else a portrait photo of the
    author, else any portrait photo; it takes that picture's caption."""
    portrait = [e for e in media["post"] if e["height"] > e["width"]]
    mine = [e for e in media["story"] if e["username"] == author] + [e for e in portrait if e["username"] == author]
    pool = mine or portrait or media["story"] or media["post"]
    src = pool[(i // 3) % len(pool)]
    return {"author": author, "caption": src["caption"] or REEL_CAPTIONS[i % len(REEL_CAPTIONS)],
            "file": src["file"], "seed": 100 + i}


def follow_plan(names: list[str], rnd: random.Random) -> list[tuple[str, str]]:
    """Who follows whom. The viewer (the first name) follows only some of the others, so the right
    column has accounts left to suggest; the others follow each other and the viewer at random."""
    viewer, others = names[0], names[1:]
    chosen = set(others[::2]) | set(others[:1])
    follows = [(viewer, b) for b in others if b in chosen]
    follows += [(a, b) for a in others for b in names if a != b and rnd.random() < 0.5]
    return follows


def plan(users: int, posts: int, reels: int, seed: int = 7) -> dict:
    rnd = random.Random(seed)
    names = NAMES[: max(2, min(users, len(NAMES)))]
    authors = names[1:] + [names[0]]
    post_plan = []
    for k in range(posts):
        w, h = SIZES[k % len(SIZES)]
        slides = 3 if k % 7 == 3 else (2 if k % 11 == 5 else 1)
        post_plan.append({
            "author": authors[k % len(authors)],
            "caption": CAPTIONS[k % len(CAPTIONS)],
            "size": (w, h),
            "slides": [{"recipe": RECIPES[(k + j * 2) % len(RECIPES)], "seed": k * 5 + j} for j in range(slides)],
        })
    rnd.shuffle(post_plan)
    reel_plan = [{"author": authors[(i * 3) % len(authors)], "caption": REEL_CAPTIONS[i % len(REEL_CAPTIONS)],
                  "seed": 100 + i} for i in range(reels)]
    story_plan = [{"author": n, "slides": rnd.choice([1, 2, 3])} for n in names[1:6]]
    follows = follow_plan(names, rnd)
    return {"names": names, "posts": post_plan, "reels": reel_plan, "stories": story_plan, "follows": follows}


def seed_all(args) -> None:
    ffmpeg = ffmpeg_exe(args.ffmpeg)
    work = Path(args.work)
    work.mkdir(parents=True, exist_ok=True)
    media = load_media(args.media_dir) if args.media_dir else None
    p = plan_from_media(media, args.reels) if media else plan(args.users, args.posts, args.reels)
    viewer = p["names"][0]
    chat = bool(args.chat and media)
    keep = tuple([viewer, *[n for n in CHAT_PARTNERS if n in p["names"]]]) if chat else ()
    with playwright_api()() as pw:
        browser = pw.chromium.launch()
        accounts, kept = signup_all(pw, browser, args.origin, p["names"], keep, work / "profiles")
        try:
            content(args, ffmpeg, work, media, p, accounts)
            if chat:
                ids = {n: accounts[n][1] for n in p["names"]}
                for partner in keep[1:]:
                    Api(args.origin, accounts[viewer][0]).json("PUT", f"/users/{ids[partner]}/follow")
                    Api(args.origin, accounts[partner][0]).json("PUT", f"/users/{ids[viewer]}/follow")
                run_chat(args.origin, kept, viewer, media, work)
        finally:
            for ctx, _ in kept.values():
                ctx.close()
            browser.close()


def content(args, ffmpeg: Path, work: Path, media: dict | None, p: dict, accounts: dict) -> None:
    api = {n: Api(args.origin, accounts[n][0]) for n in p["names"]}
    ids = {n: accounts[n][1] for n in p["names"]}
    rnd = random.Random(11)

    avatars = {e["username"]: media["root"] / e["file"] for e in media["avatar"]} if media else {}
    for i, n in enumerate(p["names"]):
        shown, bio = profile_of(n)
        api[n].json("PATCH", "/me", {"display_name": shown, "bio": bio})
        if media and n not in avatars:
            if n != p["names"][0]:
                continue
            # The viewer has no picture of its own in the folder: the middle square of a portrait photo.
            portrait = next(e for e in media["post"] if e["height"] > e["width"])
            avatars[n] = crop_square(ffmpeg, media["root"] / portrait["file"], work / "viewer-avatar.jpg")
        img = avatars.get(n) or render_still(
            ffmpeg, RECIPES[i % len(RECIPES)], 200 + i, 512, 512, work / f"avatar{i:02d}.jpg")
        up = api[n].upload(img, "avatar", "image/jpeg")
        api[n].json("PUT", "/me/avatar", {"media_id": up["id"]})
    print("avatars", flush=True)

    made = []
    for k, post in enumerate(p["posts"]):
        w, h = post["size"]
        media_ids = []
        for j, slide in enumerate(post["slides"]):
            img = (media["root"] / slide["file"]) if "file" in slide else render_still(
                ffmpeg, slide["recipe"], slide["seed"], w, h, work / f"post{k:02d}_{j}.jpg")
            media_ids.append(api[post["author"]].upload(img, "post_image", "image/jpeg")["id"])
        made.append(api[post["author"]].json(
            "POST", "/posts", {"kind": "photo", "caption": post["caption"], "media_ids": media_ids}))
        print("post", k + 1, post["author"], len(media_ids), flush=True)

    for i, reel in enumerate(p["reels"]):
        if media:
            clip = render_photo_reel(ffmpeg, media["root"] / reel["file"], i, work / f"reel{i:02d}.mp4")
        else:
            clip = render_reel(ffmpeg, reel["seed"], work / f"reel{i:02d}.mp4")
        clipped = api[reel["author"]].upload(clip, "reel_video", "video/mp4")
        made.append(api[reel["author"]].json(
            "POST", "/posts", {"kind": "reel", "caption": reel["caption"], "media_ids": [clipped["id"]]}))
        print("reel", i + 1, reel["author"], flush=True)

    for si, story in enumerate(p["stories"]):
        for j in range(story["slides"]):
            img = (media["root"] / story["file"]) if "file" in story else render_still(
                ffmpeg, RECIPES[(si + j) % len(RECIPES)], 300 + si * 3 + j, 1080, 1920,
                work / f"story{si}_{j}.jpg")
            up = api[story["author"]].upload(img, "post_image", "image/jpeg")
            api[story["author"]].json("POST", "/posts", {"kind": "story", "caption": "", "media_ids": [up["id"]]})
        print("story", story["author"], flush=True)

    for a, b in p["follows"]:
        api[a].json("PUT", f"/users/{ids[b]}/follow")
    for post in made:
        for n in p["names"]:
            if rnd.random() < 0.55:
                api[n].json("PUT", f"/posts/{post['id']}/like", {"request_id": None})
        for _ in range(rnd.choice([0, 1, 2, 3, 4])):
            n = rnd.choice(p["names"])
            api[n].json("POST", f"/posts/{post['id']}/comments", {"body": rnd.choice(COMMENTS), "request_id": None})
    print("seeded", len(made), "posts and reels for", len(p["names"]), "users")


def main(argv: list[str] | None = None) -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--database", help="the database name, sn_demo* or sn_look*")
    ap.add_argument("--origin", default="http://localhost:6200")
    ap.add_argument("--ffmpeg", default=os.environ.get("FFMPEG_BIN", ""), help="the folder holding ffmpeg")
    ap.add_argument("--work", default="seed-demo-media")
    ap.add_argument("--users", type=int, default=12)
    ap.add_argument("--posts", type=int, default=40)
    ap.add_argument("--reels", type=int, default=6)
    ap.add_argument("--media-dir", default="", help="a folder of real pictures with a manifest.json")
    ap.add_argument("--chat", action="store_true",
                    help="with --media-dir: the viewer chats with two accounts and its browser state is saved")
    ap.add_argument("--render-only", action="store_true", help="only write sample pictures into --work")
    a = ap.parse_args(argv)
    if a.render_only:
        ffmpeg = ffmpeg_exe(a.ffmpeg)
        Path(a.work).mkdir(parents=True, exist_ok=True)
        for i, recipe in enumerate(RECIPES):
            render_still(ffmpeg, recipe, i + 1, 1080, 1350, Path(a.work) / f"sample_{recipe}.jpg")
        print("rendered", len(RECIPES), "samples")
        return
    check_database(a.database or "")
    seed_all(a)


if __name__ == "__main__":
    sys.exit(main())
