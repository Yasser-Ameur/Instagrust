# sn-mls browser check

`index.html` loads the sn-mls WebAssembly module from `web/static/wasm/`, runs a round trip through every function the web client uses (identity, escrow, certificates, a two device group, save and load, STREAM) and then the PERFORMANCE P13 timings, then 100 MiB through the chunked STREAM classes and through the whole buffer functions with the module's memory after each. Its last line is `DONE ok` or `DONE failed`.

## Safari, by hand

1. Build the module from the repository root: `npm --prefix web run build:wasm`.
2. Serve the repository root on the local network: `py -m http.server 8000 --bind 0.0.0.0`.
3. On the Mac or iPhone, open `http://<this machine's LAN address>:8000/spikes/mls-browser/index.html` in Safari. The page needs no secure context: `crypto.getRandomValues` and WebAssembly both work over plain HTTP.
4. Copy the text of the page into the record; stop the server with Ctrl-C.

On the same machine, `http://127.0.0.1:8000/spikes/mls-browser/index.html` works in any browser.

## Headless, from this machine

- `py spikes/mls-browser/drive_chromium.py <url> chromium|chrome|msedge DONE` opens the page in headless Chromium (Playwright's build, or the installed Chrome or Edge with a temporary profile) and prints it.
- `node spikes/mls-browser/drive_firefox.mjs <url> DONE` does the same in headless Firefox over WebDriver BiDi, with a new temporary profile and `-no-remote`, so a Firefox already open is left alone.
- `bash spikes/mls-browser/run-in-browsers.sh <test target> [--release]` runs an sn-mls wasm-bindgen test target (`wasm`, `wasm_bench`) in both, without chromedriver or geckodriver: the test runner serves its page in interactive mode and the two drivers open it.
