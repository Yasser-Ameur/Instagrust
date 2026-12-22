# Tree scorer spike, 2026-12-19

All data is synthetic: a seeded generator of `FEATURES_V1` rows with a planted non linear label.
No number in this folder says anything about ranking quality. The verdict is ADR-60 in
`docs/spec/DECISIONS.md`.

## What was run

* LightGBM CLI 4.7.0 (official release `lightgbm.exe`), trained on 60,000 synthetic rows with
  `fixtures/train.conf`, predicted on 10,000 held out rows. Commands, seeds and the produced files
  are in `spikes/tree-scorer/fixtures/README.md`.
* Scorer one, the `lightgbm3` 1.0.11 binding: does not build on the test machine (below).
* Scorer two, our evaluator `spikes/tree-scorer/src/model.rs`, measured with
  `target/release/measure --model M --rows R --expected P --label NAME --candidates N --pages 20000`
  (`measurements.txt`, the raw output).

## Results

| | `lightgbm3` | own evaluator |
|---|---|---|
| Parity with the CLI, 10,000 rows | not measured, does not build | max abs diff 0, 0 rows over 1e-6 |
| Parity, 1,000 rows with `NaN` (stress set) | not measured | max abs diff 0, 0 rows over 1e-6 |
| Page of 300 candidates, median (3 runs) | not measured | 0.93, 1.01, 1.40 ms |
| Page of 300 candidates, p99 (3 runs) | not measured | 1.29, 3.00, 3.88 ms |
| Page of 100 candidates, median | not measured | 0.34 to 0.38 ms |
| Page of 1,000 candidates, median | not measured | 4.97 to 5.66 ms |
| Packages added, DESIGN 6.6 count | 40 in its closure (`count-crates.mjs`), 24 new to `sn-server`, which is at 288 of 300 | 0 |
| Builds here without new native tools | no | yes |

300 candidates is the timeline capacity (`feed.timeline_capacity`, DESIGN 4.7.1); a ranked page
scores at most the merged timeline. Each page is a window of consecutive held out rows, one
thread, 20,000 pages per run after 200 warm up pages. The machine was loaded by other builds
(`measurements.txt` records the process counts), so the times are indicative only; the min and max
columns of `measurements.txt` show the noise.

## The binding does not build

The `lightgbm3` binding needs `cmake` on the path to compile LightGBM's C++ and LLVM's `libclang` for `bindgen`. On the Windows machine of this run neither was available, so the C++ build stopped at the missing `cmake` (and, once a `cmake` was supplied, at `Unable to find libclang`). Both are native tools a contributor would have to install, which is the cost the verdict weighs. Nothing was installed for the attempt.

## Files

* `measurements.txt`: raw output of `measure` (parity and times), with the machine and load.
* `package-count.txt`: how the package counts were made.
