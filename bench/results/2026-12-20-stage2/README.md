# Stage 2 ranking against the plain feeds, latency (2026-12-20)

What this measures: the time `snd` takes to answer `GET /api/v1/feed/home` and `GET /api/v1/feed/reels` (limit 20) with stage 2 ranking on, against the same server with it off and against the chronological and popular feeds. It does not measure whether the ranked page is better for anyone. The quality figures are in `../2026-12-20-stage2-synthetic/`, and they come from generated data.

## Setup

- One machine, Windows 11, 24 logical CPUs, shared with other builds that were running, so absolute times are noisy and only the differences between rows of one table are worth reading. Client and server share the box, PostgreSQL 18 is private to this run, `fsync` off. Release builds of `snd` and `sn-bench`.
- Dataset (a scaled D1, not D1): `sn-bench seed --users 20000 --zipf 1.1 --mean-follows 150 --posts 1000000 --reels 40000 --days 30 --end-date 2026-12-20 --seed 1`. That is 20,000 users, 3.9 million follows (mean 193 followees each, because of the 1,000 user cohort of the seed), 1,000,000 photo posts and 40,000 reels; about 91,000 posts fall inside the 72 hour ranked window. D1 itself (100,000 users, 5 million posts) was not seeded; this is a fifth of its users and posts, chosen to finish in the time of the track. Nothing here was measured at D1 or D2.
- `deploy/bench.toml` with the listener, database and storage paths changed, `allow_weak_sandbox` on (this machine has no sandbox) and plain log lines. Rank settings: `budget_ms = 150`, the value model weights of `crates/sn-rank/tests/value.rs` (completion 5, rewatch 3, share 4.5, comment 13.5, fast skip -2, not interested -50, save 0).
- Open loop, 100 requests a second for 60 s after 30 s of warm-up (6,000 measured requests per row), viewers drawn from the seeded tokens, latency from the scheduled time. Every row finished with 0 errors and the pace was kept. `sn-bench` prints p50, p90, p99 and p99.9; it has no p95, so p90 and p99 bracket it.
- Models: "recipe models" are the six LightGBM models `crates/sn-eval/recipe/train.sh` trained on the generated log of the quality run (early stopping gave 132, 21, 42, 10, 50 and 7 trees). "500 trees per event" are six models trained on the same rows with `num_iterations=500`, no early stopping, `min_data_in_leaf=20`, which no recipe run would pick; they are there to show what a model far larger than the recipe makes costs. Vectors: 32 random dimensions for all 20,000 users and 40,000 reels, since the latency of the exact scan does not depend on their values.
- The model and vector files do not describe these seeded users and posts, so the order the server returned says nothing. Only the time is measured.

## Result

| Surface | Server | Mode | p50 ms | p90 ms | p99 ms | p99.9 ms | max ms | errors |
|---|---|---|---|---|---|---|---|---|
| home | rank off | chronological | 9.5 | 15.9 | 19.6 | 23.4 | 29.3 | 0 |
| home | rank off | ranked-0 (stage 1) | 14.4 | 20.1 | 27.7 | 31.8 | 36.8 | 0 |
| home | stage 2, 500 trees per event | chronological | 8.8 | 15.2 | 20.0 | 23.1 | 24.7 | 0 |
| home | stage 2, 500 trees per event | ranked | 55.0 | 75.1 | 96.0 | 111.9 | 132.5 | 0 |
| home | stage 2, recipe models | chronological | 9.0 | 15.6 | 18.6 | 22.7 | 28.3 | 0 |
| home | stage 2, recipe models | ranked | 16.9 | 23.5 | 32.6 | 39.9 | 41.9 | 0 |
| reels | rank off | popular | 8.4 | 14.8 | 17.4 | 21.9 | 28.0 | 0 |
| reels | rank off | ranked-0 (stage 1) | 9.4 | 15.5 | 20.9 | 25.1 | 44.4 | 0 |
| reels | stage 2, 500 trees per event | popular | 8.3 | 14.9 | 17.8 | 21.2 | 23.6 | 0 |
| reels | stage 2, 500 trees per event | ranked | 78.2 | 99.6 | 125.0 | 145.9 | 169.0 | 0 |
| reels | stage 2, recipe models | popular | 8.4 | 14.8 | 18.2 | 21.2 | 24.7 | 0 |
| reels | stage 2, recipe models | ranked | 26.2 | 34.2 | 42.8 | 54.1 | 63.4 | 0 |

"rank off, ranked-0" is the stage 1 formula that the server runs when `rank.enabled` is false (the setting's default); the "chronological" and "popular" rows were measured on each of the three servers and agree to within noise, which is the check that a person who chooses them pays nothing for stage 2 being on.

In the server, ranking one request (from the nearest items to the shaped list, `sn_rank_duration_us`) took a mean of 9.6 ms with the recipe models over a run of 6,000 mixed home and reels requests; 5,971 of them took under 32.8 ms and all under 65.5 ms (a separate 20 s run, `rk2`, not kept as a result folder). In the long recipe run the server counted 17,998 ranked requests and 2 timeouts, which were answered by the plain feed. The 500 tree run counted 18,000 ranked requests and no timeout; its slowest request took 169 ms in the client, which includes the page's own work.

## What the numbers say

- With the recipe models a ranked page costs about 8 ms more at the median on home (16.9 against 9.0) and about 18 ms more on reels (26.2 against 8.4), and 14 to 24 ms more at p99. Stage 1 ranked costs 5 ms more on home and 1 ms more on reels. So stage 2 is slower than stage 1 and than the plain feeds, and fast enough for a budget of 150 ms with room to spare.
- A model of 500 trees for each of six events costs 46 ms (home) and 70 ms (reels) at the median and 125 ms at the p99 of reels, close to the budget. A model that large would need a bigger budget or a smaller model. This is the reason `rank.budget_ms` is a setting and not a constant, and the reason 150 was kept: it is about 15 times the mean ranking time of the recipe models and holds the 500 tree models too, while an unbounded wait would not.
- PERFORMANCE section 3 asks a ranked page for p50 at most 5 ms and p99 at most 25 ms, measured at the server on a quiet box at D1. This run is scaled down and shares the machine, and its chronological rows (9.5 ms at the median, 19.6 ms at p99) already exceed the chronological targets of 3 ms and 15 ms, so none of the ranked rows can be called a pass or a fail of that target. The ranked rows were not run at 500 requests a second.

Commands: see `command.txt` in each folder. The three scripts that drove the servers are not kept; each started `snd serve` on port 6200 with the config named above, ran the four commands in this table in the order home chronological, home ranked, reels popular, reels ranked, and stopped `snd`.
