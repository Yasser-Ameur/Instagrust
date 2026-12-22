# sn-mls in the browser, 2026-12-06

PERFORMANCE P13 measured on one Windows 11 machine with an Intel family 6 processor at 2.7 GHz. Every figure is a release build. The raw output of each run is the `.txt` file beside this one.

## How it ran

- **Native:** `cargo test -p sn-mls --release --test p13_native -- --ignored --nocapture` (`sn-mls-native.txt`).
- **Browsers, through wasm-bindgen-test:** no chromedriver or geckodriver is installed here, so `npm --prefix web run bench:mls` prints SKIPPED for both browsers (`npm-bench-mls.txt`). The same test target, `tests/wasm_bench.rs`, ran instead through `bash spikes/mls-browser/run-in-browsers.sh wasm_bench --release`: wasm-bindgen-test-runner serves its page in interactive mode and two drivers open it headless, Playwright's Chromium 151 and Firefox 161 over WebDriver BiDi with a fresh profile (`sn-mls-wasm-bench-chromium-firefox.txt`). The runner page is cross-origin isolated, so `performance.now()` is fine grained in both browsers.
- **Browsers, through the check page:** `spikes/mls-browser/index.html` served over HTTP and opened headless in Chromium 151, Firefox 161 and Edge 158 (`check-page-*.txt`). This page is not isolated: Chromium rounds the clock to 0.1 ms and Firefox to 1 ms, so its small figures are coarse.
- **mls-rs 0.58:** `spikes/mls-rs-compare`, the same calls and run counts without the certificate and pin checks (`mls-rs-*.txt`).
- Safari was not run.

## sn-mls (OpenMLS 0.9.2), ms, p50 / p99

| Call | Native | Chromium 151 | Firefox 161 |
|---|---|---|---|
| create client (20 runs) | 0.022 / 0.336 | 0.050 / 0.810 | 0.080 / 0.120 |
| generate 100 key packages (20) | 15.06 / 30.56 | 18.01 / 26.91 | 23.50 / 39.26 |
| create group (100) | 0.106 / 0.242 | 0.160 / 0.405 | 0.220 / 0.540 |
| add a device: checks, commit, welcome, merge (100) | 0.635 / 1.154 | 1.070 / 2.395 | 1.420 / 2.360 |
| encrypt 1 KiB (100) | 0.063 / 0.114 | 0.115 / 0.160 | 0.160 / 0.300 |
| **create group + add + encrypt (100), target p99 50** | 0.813 / 1.374 | 1.355 / 2.685 | 1.840 / 2.820 |
| **process 1 KiB (100), target p99 5** | 0.079 / 0.154 | 0.150 / 0.210 | 0.200 / 0.340 |
| process a commit, 2 member group (40) | 0.480 / 0.702 | 0.705 / 3.000 | 0.900 / 1.380 |
| process a commit, 50 member group (40) | 1.028 / 12.289 | 1.600 / 2.095 | 2.000 / 11.900 |
| STREAM encrypt 10 MiB (5) | 5.87 / 6.07 | 105.1 / 111.5 | 103.9 / 116.6 |

Both P13 targets hold in both browsers with a wide margin. The p99 of the 50 member commit is one slow run out of 40 in two of the three columns. STREAM is about 18 times slower in WebAssembly than natively, where AES-NI is available; 10 MiB still takes about 0.1 s.

From the check page: `init()` (compile and instantiate) took 17.2 ms in Chromium, 24 ms in Firefox and 59.3 ms in Edge; the first round trip of every function (identity, escrow, certificates, a two device group, save and load, STREAM) took 53.3, 15 and 112.4 ms, the second 11.5, 13 and 34.4 ms.

## mls-rs 0.58, ms, p50 / p99

| Call | Native | Chromium 151 | Firefox 161 (1 ms clock) |
|---|---|---|---|
| create client | 0.040 / 0.134 | 0.100 / 2.100 | 0 / 4 |
| generate 100 key packages | 24.17 / 45.41 | 45.7 / 86.1 | 58 / 77 |
| create group | 0.176 / 0.258 | 0.3 / 0.5 | 0 / 1 |
| add a device: commit, welcome, apply | 0.444 / 0.689 | 0.8 / 1.0 | 1 / 2 |
| encrypt 1 KiB | 0.103 / 0.170 | 0.2 / 0.3 | 0 / 1 |
| create group + add + encrypt | 0.725 / 1.091 | 1.3 / 1.5 | 2 / 3 |
| process 1 KiB | 0.063 / 0.091 | 0.1 / 0.4 | 0 / 1 |
| process a commit, 2 member group | 0.214 / 0.305 | 0.4 / 1.0 | 0 / 2 |
| process a commit, 50 member group | 0.407 / 0.830 | 0.6 / 1.4 | 1 / 2 |

## Sizes

| | `.wasm` from cargo | after `wasm-bindgen --target web` | gzip -9 | brotli 11 |
|---|---|---|---|---|
| sn-mls (`web/static/wasm/sn_mls_bg.wasm`) | 3,746,001 B | 3,234,926 B (3.09 MiB) | 820,504 B (0.78 MiB) | 537,761 B (0.51 MiB) |
| mls-rs-compare | 2,056,073 B | 1,618,766 B (1.54 MiB) | 396,354 B (0.38 MiB) | 275,335 B (0.26 MiB) |

The P13 size target is 1.5 MiB gzip; sn-mls is at 0.78 MiB. The workspace release profile uses thin LTO with 16 codegen units and unwinding; `opt-level = "s"`, full LTO, one codegen unit and `panic = "abort"` build a smaller module (2.63 MiB, 0.59 MiB gzip in an earlier size probe). sn-mls also adds ed25519-dalek 3 and aes-gcm 0.11 next to the older versions OpenMLS's provider pulls. No wasm-opt pass was run.

## Chunked STREAM, own-proposal commits, max group

Same machine and method; the tables above were measured before these changes. New figures:

| | Native | Chromium 151 | Firefox 161 |
|---|---|---|---|
| create group + add + encrypt, p50 / p99 ms | 0.559 / 0.818 | 1.570 / 2.255 | 2.280 / 8.200 |
| process 1 KiB, p50 / p99 ms | 0.055 / 0.076 | 0.175 / 0.310 | 0.240 / 2.380 |
| max group: leaves | 512 | 512 | 512 |
| max group: largest commit / Welcome | 55,419 B / 105,307 B | same bytes | same bytes |
| adding the 512th device: commit / Welcome | 42,813 B / 96,221 B | same bytes | same bytes |
| adding the 512th device: add, then a member processes it | 10.99 ms, 5.51 ms | 92.8 ms, 9.4 ms | 123.4 ms, 12.4 ms |
| STREAM 100 MiB chunked, seal and open | | 2,320 ms | 2,826 ms |
| wasm memory before and after the chunked 100 MiB | | 25.4 to 25.4 MiB | 25.4 to 25.4 MiB |
| STREAM 100 MiB whole buffers, seal and open | | 2,371 ms | 2,746 ms |
| wasm memory after the whole buffer 100 MiB | | 225.6 MiB (never shrinks) | 225.6 MiB |

The largest commit and Welcome are about a fifth of the 512 KiB caps. Natively, peak memory grew by 440 KiB for a 1 GiB chunked stream (`sn-mls-native-chunked-1gib.txt`) and by 200 MiB for 100 MiB through the whole buffer functions (`sn-mls-native-whole-100mib.txt`). On the check page, where the 100 MiB buffers cross from JavaScript, the chunked run left the module at 29.6 MiB in all three browsers; the whole buffer run grew it to 229.8 MiB, and Edge's JavaScript heap reached 317.8 MiB beside it.

Size after `wasm-bindgen`: 3,244,091 B raw, 831,672 B gzip -9, 541,061 B brotli 11.

## Salted STREAM

Every stream now starts with its own 16 byte salt (the format of `crates/sn-mls/src/stream.rs`). Memory for 100 MiB, measured in Chromium: through the chunked classes, about 26 to 30 MiB of wasm memory and about 100 MiB of tab memory at peak (JavaScript garbage between collections); through the whole buffer functions, about 230 MiB of wasm memory and about 530 MiB of tab memory. The new timings are in `closing-round.txt`.
