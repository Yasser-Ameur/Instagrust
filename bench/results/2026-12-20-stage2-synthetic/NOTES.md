# Stage 2 ranking, offline quality on generated data (2026-12-20)

SYNTHETIC. `bench/stage2/gen.mjs` made the log this run reads: 1,600 viewers, 300 authors, 63 days, 660,633 impressions, with a hidden taste for each viewer and a hidden topic for each post that decide what is liked, completed, shared and skipped. A ranker can only be better here by what the 13 `FEATURES_V1` values (and, for matrix factorisation, the history) reveal of that taste. The generator was written for this run, with effects of the counters, the position and the viewer's past likes of an author built in, so a model that reads those features is expected to do well. The result shows that the pipeline works end to end (generator, `train.sh`, a score file, `sn-eval run --candidate-scores`) and what the numbers are on this generator. It says nothing about real people, and the gate of DESIGN 4.8.4 on our own logs has not been run (DECISIONS Revisions 73 and 82).

Commands, from the repository root, with `$Q` a scratch folder:

    node bench/stage2/gen.mjs gen $Q 7
    sn-eval run --dataset own --data $Q/own --out $Q/out-synthetic --seed 42
    node bench/stage2/gen.mjs split $Q $Q/out-synthetic/metrics.json
    LIGHTGBM=<lightgbm 4.7.0> bash crates/sn-eval/recipe/train.sh $Q/features $Q/models
    node bench/stage2/gen.mjs scores $Q $Q/models model stage2
    sn-eval run --dataset own --data $Q/own --out <this folder> --seed 42 --candidate stage2 --candidate-scores $Q/stage2.csv

The `stage2` candidate scores a test row with `sum(w_e * p_e)` over the six models and the weights of the latency run, with `position` set to 0 as the server does. `ranked-0`, `popularity`, `recency` (newest first, the chronological order) and `ials` are the harness's own. All are scored on the same candidates: the posts served to each viewer in the test window. Test window: 1,589 viewers, above the floor of 1,000 that the gate needs. Intervals are 95 percent, 1,000 resamples over viewers.

| Ranker | NDCG@10 | Recall@50 |
|---|---|---|
| stage2 (LightGBM, six events) | 0.7180 [0.7097, 0.7264] | 0.9742 [0.9710, 0.9770] |
| ials | 0.6220 [0.6129, 0.6315] | 0.9674 [0.9636, 0.9708] |
| popularity | 0.6191 [0.6098, 0.6284] | 0.9674 [0.9638, 0.9708] |
| ranked-0 (stage 1) | 0.6173 [0.6088, 0.6262] | 0.9675 [0.9640, 0.9710] |
| recency (chronological) | 0.6071 [0.5975, 0.6169] | 0.9657 [0.9614, 0.9693] |

Recall@50 is near its ceiling for every ranker because a viewer was served only about a dozen posts a day, so a fifty place list holds nearly everything; NDCG@10 is the figure that separates them. `sn-eval gate --candidate stage2` passes the two interval checks on this file and then fails the run because the data is synthetic, as it must.

What this run does not include: the author cap and the freshness floor of DESIGN 4.7.3 (`shape`) are applied after the model in the server and not here, so the offline figure is the model's alone, and what the shaping costs in NDCG was not measured.
