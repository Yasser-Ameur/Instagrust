"""Composes the README's hero, its row of phones and the social preview from the screenshots here.

  py docs/media/make_readme_art.py

Reads the @2x screenshots docs/media/capture.py wrote and web/static/icon.svg, and writes next to this file:
  hero-<theme>.webp            1280 x 720: the home feed on a desktop, with Reels and Chat on two phones
  hero-<theme>@2x.webp         the same at exactly twice the size
  phone-<screen>-<theme>.webp  one framed phone at 2x, 600 pixels wide, with transparent corners
  social-preview.png           1280 x 640, for the repository's social preview setting

Nothing inside a screen is drawn or retouched: every pixel in a frame is a capture of the app.
Needs Playwright for Python with Chromium, and Pillow.
"""

from __future__ import annotations

import base64
import io
from pathlib import Path

from PIL import Image
from playwright.sync_api import sync_playwright

HERE = Path(__file__).resolve().parent
ICON = HERE.parent.parent / "web" / "static" / "icon.svg"
SCREENS = ("home", "reels", "chat", "profile")

# The colours are DESIGN.md's; `panel` is the accent mixed into the page background.
THEMES = {
    "dark": {"panel": "#1c110d", "glow": "#5a2616", "edge": "#363636", "body": "#0b0b0b", "text": "#f5f5f5"},
    "light": {"panel": "#f7e9e3", "glow": "#eec4b3", "edge": "#dbdbdb", "body": "#ffffff", "text": "#111111"},
}

CSS = """
* { box-sizing: border-box; margin: 0; }
body { background: transparent; font-family: system-ui, "Segoe UI", sans-serif; }
.panel { position: relative; overflow: hidden;
  background: radial-gradient(circle at 50% 0%, var(--glow), var(--panel) 68%); color: var(--text); }
.window, .phone { position: absolute; background: var(--body); border: 1px solid var(--edge); overflow: hidden;
  box-shadow: 0 24px 60px rgb(0 0 0 / .32); }
.window { border-radius: 14px; }
.window img, .phone img { display: block; width: 100%; }
.phone { padding: 7px; border-radius: 34px; }
.phone img { border-radius: 27px; }
"""


def uri(path: Path) -> str:
    kind = "svg+xml" if path.suffix == ".svg" else path.suffix[1:]
    return f"data:image/{kind};base64,{base64.b64encode(path.read_bytes()).decode()}"


def shot(screen: str, view: str, theme: str) -> str:
    return uri(HERE / f"{screen}-{view}-{theme}@2x.webp")


def page_html(theme: str, width: int, height: int, body: str, panel: bool = True) -> str:
    values = ";".join(f"--{key}:{value}" for key, value in THEMES[theme].items())
    inner = f'<div class="panel" id="art" style="width:{width}px;height:{height}px">{body}</div>'
    if not panel:
        inner = f'<div id="art" style="position:relative;width:{width}px;height:{height}px">{body}</div>'
    return f'<style>{CSS}</style><div style="{values}">{inner}</div>'


def hero(theme: str) -> str:
    return (
        f'<div class="window" style="left:170px;top:56px;width:940px"><img src="{shot("home", "desktop", theme)}"></div>'
        f'<div class="phone" style="left:100px;top:176px;width:236px"><img src="{shot("reels", "phone", theme)}"></div>'
        f'<div class="phone" style="right:52px;top:176px;width:236px"><img src="{shot("chat", "phone", theme)}"></div>'
    )


def social() -> str:
    return (
        '<div style="position:absolute;left:72px;top:176px;width:560px">'
        f'<img src="{uri(ICON)}" width="88" height="88" alt="">'
        '<h1 style="font-size:76px;letter-spacing:-.03em;margin:20px 0 12px">Instagrust</h1>'
        '<p style="font-size:31px;line-height:1.35">A photo and video network you host yourself, written in Rust.</p></div>'
        f'<div class="phone" style="left:690px;top:44px;width:250px"><img src="{shot("home", "phone", "dark")}"></div>'
        f'<div class="phone" style="left:966px;top:84px;width:250px"><img src="{shot("reels", "phone", "dark")}"></div>'
    )


def main() -> None:
    with sync_playwright() as pw:
        browser = pw.chromium.launch()

        def render(html: str, scale: int) -> Image.Image:
            page = browser.new_page(viewport={"width": 1300, "height": 760}, device_scale_factor=scale)
            page.set_content(html)
            page.evaluate("() => Promise.all([...document.images].map(i => i.decode()))")
            png = page.locator("#art").screenshot(omit_background=True)
            page.close()
            return Image.open(io.BytesIO(png))

        def save(image: Image.Image, name: str) -> None:
            path = HERE / name
            image.save(path, **({} if path.suffix == ".png" else {"quality": 84, "method": 6}))
            print(f"{name}: {image.width} x {image.height}, {path.stat().st_size} bytes")

        for theme in THEMES:
            save(render(page_html(theme, 1280, 720, hero(theme)), 1).convert("RGB"), f"hero-{theme}.webp")
            save(render(page_html(theme, 1280, 720, hero(theme)), 2).convert("RGB"), f"hero-{theme}@2x.webp")
            for screen in SCREENS:
                # The screen is 284 wide inside the padding and border, in the 390 by 844 shape of a capture.
                height = round((300 - 16) * 844 / 390) + 16
                frame = (
                    f'<div class="phone" style="inset:0;box-shadow:none"><img src="{shot(screen, "phone", theme)}"></div>'
                )
                save(render(page_html(theme, 300, height, frame, panel=False), 2), f"phone-{screen}-{theme}.webp")
        save(render(page_html("dark", 1280, 640, social()), 1).convert("RGB"), "social-preview.png")
        browser.close()


if __name__ == "__main__":
    main()
