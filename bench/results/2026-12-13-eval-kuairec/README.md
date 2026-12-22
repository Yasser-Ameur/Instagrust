# Offline evaluation: kuairec

The data is KuaiRec, a fully observed short video dataset from Kuaishou (Gao et al., "KuaiRec: A Fully-observed Dataset and Insights for Evaluating Recommender Systems", CIKM 2022, https://arxiv.org/abs/2202.10842), which its authors publish under CC BY-SA 4.0 (the licence is stated in `docs/spec/DESIGN.md` section 4.8.3 and was not re-checked against the dataset page). No KuaiRec data is in this repository: the two matrices were downloaded by hand and only the aggregate metrics of this folder are kept. `crates/sn-eval/tests/fixtures/kuairec/small_matrix.csv` is eight hand written rows in KuaiRec's column layout for the parser tests, not rows copied from the dataset.

Command, from the repository root:

    cargo run -p sn-eval --release -- run --dataset kuairec --data <folder holding KuaiRec> --out <this folder> --seed 42

- Commit: `c618e822c728613f14189bd97676aec34a587f94`
- Machine: Windows x86_64, 24 logical CPUs
- Seed 42, 1000 user bootstrap resamples, 95 percent intervals
- iALS: confidence weight 10.0, 15 iterations, grid (factors/regularisation) 32/0.01, 32/0.1, 32/1.0, 64/0.01, 64/0.1, 64/1.0, 128/0.01, 128/0.1, 128/1.0
- Files read:
  - `big_matrix.csv`: 1083521226 bytes, sha256 `4ee1a72ff9ce4e86ef50525da9dfd7aefcefa717b37c9d570010f689c42f4ef9`
  - `small_matrix.csv`: 406155844 bytes, sha256 `6b601cd38b2600d8734b4aede309ad73d1e201fdc4bd76d4bc7d2534793d7d15`

## big_matrix

12530806 interactions (0 rows dropped), 7176 users, 10728 items. Validation from 1598650255457 ms to 1598870571464 ms (Unix time), test from 1598870571464 ms. iALS chosen on validation: 32 factors, regularisation 1.0.

| Window | Ranker | Users | NDCG@10 | Recall@50 | AUC |
|---|---|---|---|---|---|
| test | ials | 6849 | 0.0378 [0.0357, 0.0399] | 0.0453 [0.0438, 0.0471] | 0.7162 [0.7136, 0.7187] |
| test | popularity | 6849 | 0.0344 [0.0326, 0.0363] | 0.0303 [0.0291, 0.0315] | 0.6176 [0.6139, 0.6211] |
| test | ranked-0 | 6849 | 0.0744 [0.0718, 0.0769] | 0.0421 [0.0405, 0.0438] | 0.6765 [0.6731, 0.6799] |
| test | recency | 6849 | 0.0369 [0.0356, 0.0382] | 0.0278 [0.0266, 0.0291] | 0.7236 [0.7223, 0.7250] |
| validation | ials | 6774 | 0.0265 [0.0248, 0.0281] | 0.0334 [0.0319, 0.0349] | 0.6720 [0.6690, 0.6751] |
| validation | popularity | 6774 | 0.0108 [0.0099, 0.0118] | 0.0173 [0.0164, 0.0181] | 0.5417 [0.5386, 0.5451] |
| validation | ranked-0 | 6774 | 0.0979 [0.0951, 0.1007] | 0.0697 [0.0672, 0.0722] | 0.6197 [0.6159, 0.6231] |
| validation | recency | 6774 | 0.0036 [0.0032, 0.0041] | 0.0127 [0.0116, 0.0138] | 0.7146 [0.7129, 0.7164] |

## small_matrix

4494578 interactions (181992 rows dropped), 1411 users, 3327 items. Validation from 1597388594339 ms to 1597977254036 ms (Unix time), test from 1597977254036 ms. iALS chosen on validation: 64 factors, regularisation 1.0.

| Window | Ranker | Users | NDCG@10 | Recall@50 | AUC |
|---|---|---|---|---|---|
| test | ials | 1409 | 0.2917 [0.2798, 0.3028] | 0.3794 [0.3699, 0.3898] | 0.6737 [0.6682, 0.6797] |
| test | popularity | 1409 | 0.2448 [0.2348, 0.2548] | 0.3571 [0.3487, 0.3657] | 0.6538 [0.6492, 0.6585] |
| test | ranked-0 | 1409 | 0.5896 [0.5780, 0.6012] | 0.5233 [0.5160, 0.5310] | 0.8164 [0.8134, 0.8192] |
| test | recency | 1409 | 0.3375 [0.3291, 0.3454] | 0.4291 [0.4225, 0.4363] | 0.7499 [0.7465, 0.7531] |
| validation | ials | 1410 | 0.3083 [0.2969, 0.3202] | 0.3206 [0.3115, 0.3295] | 0.7165 [0.7110, 0.7218] |
| validation | popularity | 1410 | 0.2529 [0.2427, 0.2635] | 0.2977 [0.2906, 0.3054] | 0.7168 [0.7126, 0.7209] |
| validation | ranked-0 | 1410 | 0.4170 [0.4070, 0.4271] | 0.3689 [0.3625, 0.3752] | 0.7893 [0.7865, 0.7918] |
| validation | recency | 1410 | 0.1712 [0.1636, 0.1786] | 0.2092 [0.2050, 0.2134] | 0.6270 [0.6238, 0.6305] |

The gate of DESIGN 4.8.4, which exits non zero unless the candidate's test NDCG@10 interval lies above popularity's and iALS's:

    cargo run -p sn-eval --release -- gate --candidate <ranker> --metrics <this folder>/metrics.json
