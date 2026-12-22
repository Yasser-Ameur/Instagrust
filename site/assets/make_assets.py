"""Builds the page's pictures from the screenshots in docs/media, after docs/media/capture.py has run.

  py site/assets/make_assets.py

For each of the three screens the page shows (home on a desktop, chat on a phone, reels on a phone)
and each theme it writes <name>-<theme>.webp at 1x and <name>-<theme>@2x.webp at 2x into this folder.
The page asks for each file under 300 KB, so a file over that is saved again at a lower quality until
it fits. Every pixel size is printed, and a 2x file that is not exactly twice its 1x stops the script.
"""

from __future__ import annotations

from pathlib import Path

from PIL import Image

HERE = Path(__file__).resolve().parent
MEDIA = HERE.parent.parent / "docs" / "media"
LIMIT = 300 * 1000
SOURCES = {"hero": "home-desktop", "chat": "chat-phone", "reels": "reels-phone"}


def save(img: Image.Image, path: Path) -> None:
    for quality in range(82, 40, -6):
        img.save(path, quality=quality, method=6)
        if path.stat().st_size <= LIMIT:
            return
    raise SystemExit(f"{path.name} stays over {LIMIT} bytes")


def main() -> None:
    for out_name, src in SOURCES.items():
        for theme in ("dark", "light"):
            one = Image.open(MEDIA / f"{src}-{theme}.webp").convert("RGB")
            two = Image.open(MEDIA / f"{src}-{theme}@2x.webp").convert("RGB")
            if two.size != (one.width * 2, one.height * 2):
                raise SystemExit(f"{src}-{theme}: the 2x file is {two.size}, the 1x file {one.size}")
            for img, suffix in ((one, ""), (two, "@2x")):
                path = HERE / f"{out_name}-{theme}{suffix}.webp"
                save(img, path)
                print(f"{path.name}: {img.width} x {img.height}, {path.stat().st_size} bytes")


if __name__ == "__main__":
    main()
