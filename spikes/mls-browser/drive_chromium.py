"""Opens a page in headless Chromium through Playwright and prints the text of its #output
element once it holds the end marker: the wasm-bindgen-test-runner page in interactive mode
(`NO_HEADLESS=1`), or index.html of this folder.

    py drive_chromium.py <url> [chromium|chrome|msedge] [marker] [timeout_s]

`chromium` is Playwright's own build; `chrome` and `msedge` start the installed browser with a
fresh temporary profile, headless, so a browser the user has open is not touched.
"""

import sys

from playwright.sync_api import sync_playwright

url = sys.argv[1]
which = sys.argv[2] if len(sys.argv) > 2 else "chromium"
marker = sys.argv[3] if len(sys.argv) > 3 else "test result:"
timeout_s = float(sys.argv[4]) if len(sys.argv) > 4 else 600

with sync_playwright() as pw:
    kwargs = {} if which == "chromium" else {"channel": which}
    browser = pw.chromium.launch(headless=True, **kwargs)
    page = browser.new_page()
    errors = []
    console = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.on("console", lambda m: console.append(m.text))
    page.goto(url)
    try:
        page.wait_for_function(
            "m => (document.getElementById('output')?.textContent || '').includes(m)",
            arg=marker,
            timeout=timeout_s * 1000,
            polling=500,
        )
        ok = True
    except Exception as e:  # noqa: BLE001 - the page text below says what happened
        ok = False
        errors.append(str(e).splitlines()[0])
    print(f"browser: {which} {browser.version}")
    print(page.evaluate("navigator.userAgent"))
    print(page.evaluate("document.getElementById('output')?.textContent || ''"))
    for line in console:
        print("console:", line)
    for e in errors:
        print("page error:", e)
    browser.close()
    sys.exit(0 if ok else 1)
