"""Walks the home page with the Tab key and checks that every stop can be seen.

A stop is seen when it has a size, lies inside the window (wholly across, centred down), is not hidden, and either paints or
shows a focus ring on itself or on the label or the neighbour that stands for it (the mode radios
paint nothing of their own). A stop that fails is printed with where it was.

  py scripts/home_focus_walk.py --origin http://localhost:6200 --state state.json [--path /]

The state file is a Playwright storage state of a signed in browser. It runs at 390 and 1440 px
wide, in a light and a dark colour scheme, and exits 1 when any stop is not seen. Playwright is
imported only when the walk runs (pip install playwright, then python -m playwright install
chromium).
"""

from __future__ import annotations

import argparse
import sys

VIEWPORTS = [(390, 844, True), (1440, 900, False)]
MAX_STOPS = 80
SETTLE_MS = 450

# Reads the focused element: its box, whether it paints, and whether it or what stands for it shows
# a ring.
READ_STOP = """() => {
  const el = document.activeElement;
  if (!el || el === document.body) return null;
  const box = el.getBoundingClientRect();
  const style = getComputedStyle(el);
  const rings = (node) => {
    if (!node) return false;
    const s = getComputedStyle(node);
    return s.outlineStyle !== 'none' && parseFloat(s.outlineWidth) > 0;
  };
  const stands = [el, el.nextElementSibling, el.previousElementSibling, el.closest('label')];
  const name = (el.getAttribute('aria-label') || el.innerText || el.value || '').trim().slice(0, 40);
  return {
    tag: el.tagName.toLowerCase() + (el.type ? '[' + el.type + ']' : ''),
    name,
    x: box.x, y: box.y, w: box.width, h: box.height,
    vw: innerWidth, vh: innerHeight,
    hidden: style.visibility !== 'visible' || style.display === 'none',
    opacity: parseFloat(style.opacity),
    ring: stands.some(rings),
  };
}"""


def problem(stop: dict) -> str | None:
    """Why this stop cannot be seen, or None when it can."""
    if stop["hidden"]:
        return "hidden"
    if stop["w"] <= 0 or stop["h"] <= 0:
        return "no size"
    cy = stop["y"] + stop["h"] / 2
    across = stop["x"] >= -1 and stop["x"] + stop["w"] <= stop["vw"] + 1
    if not (across and 0 <= cy <= stop["vh"]):
        return f"outside the window at x {stop['x']:.0f}, y {stop['y']:.0f}"
    if stop["opacity"] == 0 and not stop["ring"]:
        return "paints nothing and shows no ring"
    return None


def tab(page) -> None:
    """One Tab, then a wait for the smooth scroll that brings the stop into view to end."""
    page.keyboard.press("Tab")
    page.wait_for_timeout(SETTLE_MS)


def walk(page) -> list[dict]:
    tab(page)
    stops: list[dict] = []
    seen = set()
    for _ in range(MAX_STOPS):
        stop = page.evaluate(READ_STOP)
        if stop is None:
            break
        key = (stop["tag"], stop["name"], round(stop["x"]), round(stop["y"]))
        if key in seen:
            break
        seen.add(key)
        stops.append(stop)
        tab(page)
    return stops


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--origin", required=True)
    ap.add_argument("--state", required=True)
    ap.add_argument("--path", default="/")
    args = ap.parse_args()
    from playwright.sync_api import sync_playwright

    failed = 0
    with sync_playwright() as pw:
        browser = pw.chromium.launch()
        for scheme in ("light", "dark"):
            for width, height, phone in VIEWPORTS:
                context = browser.new_context(
                    storage_state=args.state,
                    viewport={"width": width, "height": height},
                    color_scheme=scheme,
                    is_mobile=phone,
                    has_touch=phone,
                )
                page = context.new_page()
                page.goto(args.origin + args.path)
                page.wait_for_timeout(4000)
                got = page.locator("button:has-text('Got it')")
                if got.count():
                    got.first.click()
                    page.wait_for_timeout(300)
                stops = walk(page)
                bad = [(s, problem(s)) for s in stops if problem(s)]
                print(
                    f"{width}x{height} {scheme}: {len(stops)} stops, {len(bad)} not seen"
                )
                for s, why in bad:
                    print(f"  {s['tag']} {s['name']!r}: {why}")
                failed += len(bad)
                context.close()
        browser.close()
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
