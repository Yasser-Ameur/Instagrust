# Fixtures of the tree scorer spike

All data here is synthetic. It was written by `src/synth.rs` from a seed, and the label was
planted by a made up rule. No file here, and no number computed from them, says anything about
ranking quality. They exist so that the scorer of the production crate `sn-rank` can be tested
against the LightGBM command line tool, which is the reference (DESIGN 4.8.5).

The model, prediction and config files are output of the official LightGBM 4.7.0 command line tool (https://github.com/microsoft/LightGBM, MIT licence, see `THIRD-PARTY-NOTICES.md`).

## Files

| File | What it is | How it was made |
|---|---|---|
| `model.txt` | LightGBM 4.7.0 text model, 100 trees of 15 leaves, `binary` objective, 13 features in `FEATURES_V1` order | `train.conf`, command 3 below |
| `rows.tsv` | 10,000 held out rows, one header line of the 13 feature names, then tab separated values, no label | command 2 below |
| `predictions.txt` | the CLI's `predict` output for `rows.tsv`, one probability per line, 17 significant digits | command 4 below |
| `train.conf` | the training config of `model.txt` | written by hand |
| `nan/model.txt` | a second, small model (40 trees) trained on rows with `NaN`, so that its splits carry the missing value rules | `nan.conf`, command 6 below |
| `nan/rows.tsv` | 1,000 rows in which some values of `author_followers`, `caption_chars` and the two affinity counts are `NaN` | command 5 below |
| `nan/predictions.txt` | the CLI's `predict` output for `nan/rows.tsv` | command 7 below |
| `nan.conf` | the training config of `nan/model.txt` | written by hand |

DESIGN defines no missing value for any `FEATURES_V1` feature, so the `nan/` set is a stress
case beyond the design: it tells whether a scorer follows LightGBM's `decision_type` rules
(missing type none, zero, NaN, and the default direction).

## Seeds and generator

`synth::dataset(seed, rows, with_label, missing)` in `spikes/tree-scorer/src/synth.rs` uses
splitmix64 and only IEEE basic operations (no `ln`, `exp`, `sin`), so one seed gives the same
bytes on any machine. Every value is a whole number or a multiple of 1/64, so it is exact as a
`f32` and as a `f64` and reads back the same from its text. The test `the_fixtures_come_from_their_seeds`
regenerates `rows.tsv` and `nan/rows.tsv` and compares bytes.

| Set | Seed | Rows |
|---|---|---|
| training, main model (not committed, 3 MB) | 8001 | 60,000, with label |
| held out rows of `rows.tsv` | 8002 | 10,000 |
| training, `nan/` model (not committed, 1 MB) | 8003 | 20,000, with label, with `NaN` |
| `nan/rows.tsv` | 8004 | 1,000, with `NaN` |

All 10,000 rows are committed, so no row has to be regenerated to run the parity test.

## Commands

Run from `spikes/tree-scorer` with the spike built (`cargo build --release --locked`; `gen` is
`target/release/gen`). `LGBM` is the LightGBM 4.7.0 command line tool (official release
`lightgbm.exe`, version 4.7.0). The training files go to a scratch folder, `$DATA`.

```
1. gen --seed 8001 --rows 60000 --label --out $DATA/train.tsv
2. gen --seed 8002 --rows 10000 --out fixtures/rows.tsv
   (in fixtures/)
3. LGBM config=train.conf data=$DATA/train.tsv
4. LGBM task=predict data=rows.tsv header=true input_model=model.txt output_result=predictions.txt
5. gen --seed 8004 --rows 1000 --nan --out fixtures/nan/rows.tsv
   gen --seed 8003 --rows 20000 --label --nan --out $DATA/train-nan.tsv
6. LGBM config=nan.conf data=$DATA/train-nan.tsv
7. LGBM task=predict data=nan/rows.tsv header=true input_model=nan/model.txt output_result=nan/predictions.txt
```

`train.conf` holds `num_threads = 1`, `deterministic = true`, `force_row_wise = true` and
`seed = 8001` (`8003` for `nan.conf`), so the same training file gives the same model. The
`[data: ...]` line near the end of each model file is LightGBM's record of the path it was
trained from, a scratch folder of the machine that made it.

## Reading the files

* `rows.tsv`: line 1 is the header, then one row per line, 13 columns in `FEATURES_V1` order:
  `age_hours`, `likes`, `comments`, `views`, `completions`, `author_followers`, `is_video`,
  `is_reel`, `caption_chars`, `viewer_follows_author`, `viewer_author_likes_30d`,
  `viewer_author_comments_30d`, `position`. `NaN` is the literal `NaN`.
* `predictions.txt`: line `i` is the prediction for data row `i` (header not counted), the
  probability after the `binary` objective's sigmoid, as the CLI prints it.
* Ranges follow DESIGN 4.7.3: `age_hours` in [0, 72), counts whole numbers, `is_reel` implies
  `is_video`, `caption_chars` at most 2,200, `position` below 300.
