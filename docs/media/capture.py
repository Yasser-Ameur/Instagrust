"""Captures the screenshots and the walkthrough GIF in this folder from a running demo stack.

It writes, next to this file:
  <screen>-<view>-<theme>.webp       the 1x screenshot (the README embeds these)
  <screen>-<view>-<theme>@2x.webp    the same screen at a device pixel ratio of 2, exactly twice the size
  walkthrough.gif                    six scenes of one task (Newest first, then reply to a note), 3 seconds each
where <screen> is home, reels, chat or profile (a friend's profile, ada.lake, because the viewer posts nothing), <view> is desktop (1280 by 800) or phone (390 by 844)
and <theme> is dark or light.

Before it runs, start the demo stack and fill it with the seed script, both from the repository root
(the demo stack's own docstring lists the environment variables):

  py scripts/demo_stack.py up
  py scripts/seed_demo_content.py --database <the DEMO_DB name> --origin http://localhost:<DEMO_PORT> \\
      --ffmpeg <folder holding ffmpeg> --work <seed work folder> --media-dir <folder of demo pictures> --chat

Then:

  py docs/media/capture.py --origin http://localhost:<DEMO_PORT> --profiles <seed work folder>/profiles

The seed keeps one Chromium profile for the viewer (sam.rivera) and for the two accounts the viewer
chats with. A chat's keys live only in those profiles, and the server moves a device's chat state
on each time the profile is opened, so the script opens the profiles in place and a copy of one
would be refused as a device that was away too long. A run therefore uses up the seed: seed a
fresh database again before capturing a second time. The seed makes no notes, so the script first has the two chat
partners post one each through the app's own API, which is what fills the notes tray in the chat
screens. Needs Playwright for Python with Chromium, and Pillow.
"""

from __future__ import annotations

import argparse
import json
import shutil
import sys
from pathlib import Path

from PIL import Image
from playwright.sync_api import sync_playwright

HERE = Path(__file__).resolve().parent
VIEWER = "sam.rivera"
NOTES = {"ada.lake": "Lake is glass this morning", "marco_r": "Back from the bookshop with four books"}
REPLY = "Lake mornings are the best ones"
VIEWS = {"desktop": (1280, 800, False), "phone": (390, 844, True)}
SCREENS = {"home": "/", "reels": "/reels", "chat": "/chat", "profile": "/u/ada.lake"}
GIF_WIDTH = 1100
GIF_HOLD_MS = 3000


def settle(page, seconds: float = 1.0) -> None:
    """Waits until every visible picture has loaded, then a moment for the layout to rest."""
    page.wait_for_timeout(2500)
    for _ in range(40):
        pending = page.evaluate(
            "() => [...document.images].filter(i => i.getBoundingClientRect().width > 0 && !(i.complete && i.naturalWidth > 0)).length"
        )
        if not pending:
            break
        page.wait_for_timeout(250)
    page.wait_for_timeout(int(seconds * 1000))


def dismiss_intro(page) -> None:
    got = page.locator("button:has-text('Got it')")
    if got.count():
        got.first.click(no_wait_after=True)
        page.wait_for_timeout(400)


class Runner:
    def __init__(self, pw, origin: str, profiles: Path, work: Path) -> None:
        self.pw, self.origin, self.profiles, self.work = pw, origin.rstrip("/"), profiles, work

    def context(self, who: str, width: int, height: int, scheme: str, mobile: bool, scale: int):
        return self.pw.chromium.launch_persistent_context(
            str(self.profiles / who),
            viewport={"width": width, "height": height},
            color_scheme=scheme,
            is_mobile=mobile,
            has_touch=mobile,
            device_scale_factor=scale,
        )

    def post_notes(self) -> None:
        for who, text in NOTES.items():
            ctx = self.context(who, 1000, 900, "light", False, 1)
            page = ctx.new_page()
            page.goto(self.origin + "/")
            page.wait_for_timeout(2500)
            reply = ctx.request.put(
                self.origin + "/api/v1/me/note",
                data=json.dumps({"text": text}),
                headers={"Origin": self.origin, "Content-Type": "application/json"},
            )
            if reply.status != 200:
                raise SystemExit(f"{who} could not post a note: {reply.status}")
            ctx.close()

    def shots(self, out: Path) -> None:
        for theme in ("dark", "light"):
            for view, (width, height, mobile) in VIEWS.items():
                for scale in (1, 2):
                    ctx = self.context(VIEWER, width, height, theme, mobile, scale)
                    page = ctx.new_page()
                    for screen, path in SCREENS.items():
                        page.goto(self.origin + path)
                        settle(page, 3.0 if screen == "reels" else 1.0)
                        dismiss_intro(page)
                        name = f"{screen}-{view}-{theme}"
                        raw = self.work / f"{name}@{scale}x.png"
                        page.screenshot(path=str(raw))
                        suffix = "" if scale == 1 else f"@{scale}x"
                        Image.open(raw).save(out / f"{name}{suffix}.webp", quality=80, method=6)
                    ctx.close()
                    print("shot", theme, view, scale, flush=True)

    def walkthrough(self, out: Path) -> None:
        """One task: switch the feed to Newest first, then answer a friend's note."""
        scenes = self.work / "scenes"
        shutil.rmtree(scenes, ignore_errors=True)
        scenes.mkdir(parents=True)
        ctx = self.context(VIEWER, 1280, 800, "light", False, 1)
        page = ctx.new_page()
        page.goto(self.origin + "/")
        settle(page)
        dismiss_intro(page)
        page.screenshot(path=str(scenes / "1.png"))
        page.get_by_role("radio", name="Newest first").check(force=True)
        settle(page)
        page.screenshot(path=str(scenes / "2.png"))
        page.get_by_role("link", name="Chat", exact=False).first.click()
        settle(page)
        page.screenshot(path=str(scenes / "3.png"))
        page.get_by_role("button", name="ada.lake: " + NOTES["ada.lake"]).click()
        page.wait_for_timeout(1200)
        page.screenshot(path=str(scenes / "4.png"))
        page.get_by_role("button", name="Reply").click()
        settle(page)
        page.screenshot(path=str(scenes / "5.png"))
        page.get_by_placeholder("Message").fill(REPLY)
        page.get_by_role("button", name="Send").click()
        settle(page, 1.5)
        page.screenshot(path=str(scenes / "6.png"))
        ctx.close()
        frames = []
        for n in range(1, 7):
            img = Image.open(scenes / f"{n}.png").convert("RGB")
            frames.append(img.resize((GIF_WIDTH, round(img.height * GIF_WIDTH / img.width)), Image.LANCZOS))
        frames[0].save(
            out / "walkthrough.gif",
            save_all=True,
            append_images=frames[1:],
            duration=GIF_HOLD_MS,
            loop=0,
            optimize=True,
        )


def main(argv: list[str] | None = None) -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--origin", required=True)
    ap.add_argument("--profiles", required=True, type=Path, help="the seed's work folder, profiles/ inside it")
    ap.add_argument("--work", type=Path, default=Path("capture-work"), help="scratch folder, may be deleted")
    ap.add_argument("--out", type=Path, default=HERE)
    ap.add_argument("--only", choices=("shots", "gif"), help="run one half")
    args = ap.parse_args(argv)
    args.work.mkdir(parents=True, exist_ok=True)
    with sync_playwright() as pw:
        run = Runner(pw, args.origin, args.profiles, args.work)
        run.post_notes()
        if args.only != "gif":
            run.shots(args.out)
        if args.only != "shots":
            run.walkthrough(args.out)


if __name__ == "__main__":
    sys.exit(main())
