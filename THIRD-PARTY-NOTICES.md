# Third party notices

This project is licensed under AGPL-3.0-only (see `LICENSE`). It builds on other people's work. This page lists what is credited by hand and says how to list everything else.

## Material in the repository

### LightGBM (MIT)

The files under `crates/sn-rank/tests/fixtures/lightgbm-4.7.0/` and `spikes/tree-scorer/fixtures/` (model text, predictions, training configuration) are output of the official LightGBM 4.7.0 command line tool, run on synthetic data generated in this repository. They are test fixtures for the tree evaluator in `sn-rank`, which is original code and does not contain LightGBM source. LightGBM is copyright Microsoft Corporation and its contributors, released under the MIT licence: https://github.com/microsoft/LightGBM

### FFmpeg (external tool, not distributed)

FFmpeg and `ffprobe` are run as separate processes by the media worker, and are used by the scripts `fixtures/images/make.py` and `fixtures/video/make.py` to generate the test images and videos from synthetic sources (`testsrc2`, `gradients`, `sine`). No FFmpeg code is linked into or shipped with this project. Whoever installs FFmpeg takes it under the licence of the build they choose: https://ffmpeg.org/legal.html

### KuaiRec (evaluation data, not distributed)

The offline evaluation harness `sn-eval` can read the KuaiRec dataset, and `bench/results/2026-12-13-eval-kuairec/` holds aggregate metrics computed from it. No KuaiRec rows are in the repository. The dataset is published by its authors under CC BY-SA 4.0. If you use it, cite:

> Chongming Gao, Shijun Li, Wenqiang Lei, Jiawei Chen, Biao Li, Peng Jiang, Xiangnan He, Jiaxin Mao, Tat-Seng Chua. KuaiRec: A Fully-observed Dataset and Insights for Evaluating Recommender Systems. CIKM 2022. https://arxiv.org/abs/2202.10842

### Test media and screenshots

Every picture, video and screenshot in the repository is generated from synthetic sources or drawn by scripts in this repository (`docs/assets/`, `fixtures/`). The people in the demo screens are invented.

## Libraries

### Rust crates

Every crate that is built is pinned in `Cargo.lock`, and `deny.toml` lists the licences the project accepts (all compatible with AGPL-3.0). `cargo deny check licenses` enforces the list in CI. To print the licence of every crate:

```bash
cargo install cargo-deny --locked
cargo deny list
```

or, without extra tools, `cargo metadata --locked --format-version 1`, whose `packages[].license` field holds the SPDX expression of each one. The MLS implementation is OpenMLS (MIT).

### npm packages

The web app depends on four packages at runtime: `hls.js` (Apache-2.0), `jsqr` (Apache-2.0), `qrcode-generator` (MIT) and `thumbhash` (MIT). Their licences and those of the development tools are in `web/package-lock.json`. To list them all:

```bash
npm --prefix web ci
npm --prefix web ls --all
```

`npm --prefix web ls --all` shows the tree. The licence text of each package is in its folder under `web/node_modules/` after `npm ci`.

### Compiled web module

`web/static/wasm/` is built from the `sn-mls` crate and its dependencies (OpenMLS, wasm-bindgen and the RustCrypto crates), each under a licence that `deny.toml` accepts. A release build of the web app contains that module, so the notices of those crates apply to it. Use the Rust listing above to read them.
