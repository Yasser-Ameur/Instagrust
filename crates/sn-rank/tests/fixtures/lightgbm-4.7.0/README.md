# LightGBM 4.7.0 parity fixtures for sn-rank

These files were made by the official LightGBM command line tool, v4.7.0, and are read by
`crates/sn-rank/tests/lightgbm_parity.rs`. The binary is not committed.

Three models, each trained on 800 seeded rows of six features (integers, eighths and NaN, with
zeros in the last feature; the values are exact in f32 so the f32 row of sn-rank and the double
the tool parses are the same number):

- `binary`: objective `binary`, default missing handling (NaN is its own missing type).
- `zeromiss`: objective `binary` with `zero_as_missing=true` (missing type zero).
- `regress`: objective `regression` with `use_missing=false` (missing type none).

`eval.csv` holds 255 rows (250 seeded, then 5 edge rows: all NaN, all zero, large values, mixed).
The first column is a label the tool ignores. Per model, `<name>.out.txt` is the tool's `predict`
output (the objective applied) and `<name>.raw.txt` its `predict_raw_score=true` output.

The exact commands, run from the fixture folder with `<lightgbm>` the v4.7.0 executable:

```
<lightgbm> config=<name>.train.conf
<lightgbm> config=<name>.pred.out.conf
<lightgbm> config=<name>.pred.raw.conf
```

Poisson was a fourth model; ADR-60 limits stage 2 to binary and regression, so it and its files are gone.

The data was drawn once by a throwaway script from the seed 20261219 and is not regenerated; the
`train_*.csv` files are what the tool read.

## Edge fixtures

Four more models, each with its own evaluation rows, made by `make_edge_fixtures.py` from the seed
20261219 (the training data is committed; the evaluation rows are written from the thresholds of
the model the tool wrote):

- `edge_nan`: objective `binary`, NaN is its own missing type.
- `edge_zero`: objective `binary` with `zero_as_missing=true` (missing type zero).
- `edge_none`: objective `regression` with `use_missing=false` (missing type none).
- `bigvals`: objective `regression`, 31 leaves, feature 5 holds values near the f32 maximum and
  NaN is spread over three features. The tool wrote six `inf` thresholds into it.

Each `<name>.eval.csv` holds the f32 of 1e-35 and of minus 1e-35, the f32 on each side of both,
both zeros, subnormals, NaN, the largest f32 values and the f32 on each side of every threshold of
the model (and for `bigvals` also `inf` and `-inf` as feature values). The tool reads these with
`precise_float_parser=true`: its default parser is not exact on a value that equals a threshold.

The exact commands, run from this folder with `<lightgbm>` the v4.7.0 executable, per `<name>`:

```
py make_edge_fixtures.py <lightgbm>
```

which runs, for each name in `edge_nan`, `edge_zero`, `edge_none`, `bigvals`:

```
<lightgbm> config=<name>.train.conf
<lightgbm> config=<name>.pred.out.conf
<lightgbm> config=<name>.pred.raw.conf
```

`<name>.out.txt` is the transformed score and `<name>.raw.txt` the raw score.

The tool writes thresholds that are bin boundaries, never an f32 value, so no row can hold exactly
a threshold and a flipped `<=` would pass. `edge_nan_exact`, `edge_zero_exact` and
`edge_none_exact` are those three models with every finite threshold rounded to the nearest f32
(by `make_edge_fixtures.py`, which also rewrites the `tree_sizes` line); the tool scores the same
`<name>.eval.csv` with them (`<name>_exact.pred.out.conf`, `<name>_exact.pred.raw.conf`), and the
rows that sit on, just below and just above each threshold then fall on both sides of a `<=`.
