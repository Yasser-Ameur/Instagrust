P1 home feed: p50 26.18 ms, p90 34.21 ms, p99 42.78 ms, p99.9 54.08 ms and max 63.39 ms over 6000 successful requests, asked for 100 requests a second for 60 s after 30 s of warm-up, surface reels, mode ranked, limit 20, at 127.0.0.1:6200, dataset D1. Requests: 6000, errors: 0, error share: 0.00%; the percentiles are over the 6000 successful requests only.

Pace: asked for 100 requests a second; over the measured window the tool sent 100.0 a second and completed 100.0 a second, and the whole run took 90.0 s for a plan of 90.0 s.

Command: `sn-bench load feed --surface reels --mode ranked --rate 100 --duration 60s --warmup 30s --addr 127.0.0.1:6200 --users-from-dataset D1 --data-dir <seed folder> --results-dir <results folder>/recipe --id recipe-reels-ranked`. See `machine.txt` for the machine and `result.json` for every number.
