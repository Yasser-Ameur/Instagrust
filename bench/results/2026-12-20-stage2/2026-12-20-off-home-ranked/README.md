P1 home feed: p50 14.36 ms, p90 20.06 ms, p99 27.71 ms, p99.9 31.76 ms and max 36.77 ms over 6000 successful requests, asked for 100 requests a second for 60 s after 30 s of warm-up, surface home, mode ranked, limit 20, at 127.0.0.1:6200, dataset D1. Requests: 6000, errors: 0, error share: 0.00%; the percentiles are over the 6000 successful requests only.

Pace: asked for 100 requests a second; over the measured window the tool sent 100.0 a second and completed 100.0 a second, and the whole run took 90.0 s for a plan of 90.0 s.

Command: `sn-bench load feed --surface home --mode ranked --rate 100 --duration 60s --warmup 30s --addr 127.0.0.1:6200 --users-from-dataset D1 --data-dir <seed folder> --results-dir <results folder>/off --id off-home-ranked`. See `machine.txt` for the machine and `result.json` for every number.
