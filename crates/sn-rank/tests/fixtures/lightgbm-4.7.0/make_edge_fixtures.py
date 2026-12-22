"""Makes the edge fixtures of sn-rank (see README.md in this folder).

    py make_edge_fixtures.py <path to the LightGBM 4.7.0 executable>

For each model it writes the training data, trains with the tool, then writes the evaluation rows
from the thresholds of the model the tool wrote (the f32 neighbours of every threshold, the f32
of 1e-35 and its neighbours on both sides, zeros of both signs, subnormals, NaN, large values),
and asks the tool for the raw and the transformed scores with precise_float_parser=true.
The data is drawn from the seed 20261219 and is committed; this script is the record of how.
"""

import re
import subprocess
import sys
from pathlib import Path

import numpy as np

HERE = Path(__file__).resolve().parent
TOOL = sys.argv[1]
F32 = np.float32
Z = F32(1e-35)
N_FEATURES = 6


def num(v):
    v = float(F32(v))
    if v != v:
        return "nan"
    if v in (float("inf"), float("-inf")):
        return "inf" if v > 0 else "-inf"
    return repr(v)


def write_csv(path, rows, labels=None):
    with open(path, "w", newline="\n") as f:
        for i, r in enumerate(rows):
            lab = "0" if labels is None else repr(float(labels[i]))
            f.write(lab + "," + ",".join(num(v) for v in r) + "\n")


def tiny_pool(rng, n):
    base = [0.0, -0.0, Z, -Z, np.nextafter(Z, F32(1)), np.nextafter(-Z, F32(-1)),
            np.nextafter(Z, F32(0)), np.nextafter(-Z, F32(0)), 1e-36, -1e-36, 1e-34, -1e-34,
            1e-40, -1e-40, 1.4e-45, -1.4e-45]
    return [F32(base[i]) for i in rng.integers(0, len(base), n)]


def train_rows(rng, n, big):
    rows = np.zeros((n, N_FEATURES), dtype=np.float32)
    for i in range(n):
        r = rows[i]
        r[0] = rng.normal()
        if rng.random() < 0.3:
            r[0] = tiny_pool(rng, 1)[0]
        r[1] = float(rng.integers(-3, 4))
        if rng.random() < 0.2:
            r[1] = np.nan
        r[2] = 0.0 if rng.random() < 0.5 else rng.normal()
        r[3] = tiny_pool(rng, 1)[0] if rng.random() < 0.7 else rng.normal()
        r[4] = rng.normal() * 3
        r[5] = rng.choice([-3e38, 3e38, 2.9e38, -2.9e38, 0.0, 1.0, -1.0]) if big else rng.normal()
        if big:
            for k in (2, 4, 5):
                if rng.random() < 0.15:
                    r[k] = np.nan
    return rows


def labels_of(rows, kind):
    x = np.nan_to_num(rows.astype(np.float64), nan=0.0)
    s = (x[:, 0] > 0) * 1.0 + (x[:, 2] != 0) * 1.0 + (x[:, 3] > 0) * 1.5 + (x[:, 5] > 0) * 1.0
    s = s + 0.3 * x[:, 4] + (x[:, 1] > 0)
    if kind == "binary":
        return (s + 0.2 * np.random.default_rng(5).normal(size=len(s)) > 2.2).astype(int)
    return np.round(s, 6)


def thresholds(model_text):
    pairs = set()
    for tree in model_text.split("Tree=")[1:]:
        feats = thr = None
        for line in tree.splitlines():
            if line.startswith("split_feature="):
                feats = [int(v) for v in line.split("=")[1].split()]
            if line.startswith("threshold="):
                thr = [float(v) for v in line.split("=")[1].split()]
        if feats:
            pairs.update(zip(feats, thr))
    return sorted(pairs)


def probes():
    p = [0.0, -0.0, Z, -Z, 1e-36, -1e-36, 1e-34, -1e-34, 1e-40, -1e-40, 1.4e-45, -1.4e-45,
         1.1754942e-38, -1.1754942e-38, 1.17549435e-38, 1.0, -1.0, 3e38, -3e38,
         np.finfo(np.float32).max, -np.finfo(np.float32).max, np.nan]
    for z in (Z, -Z):
        p += [np.nextafter(z, F32(np.inf)), np.nextafter(z, F32(-np.inf))]
    return [F32(v) for v in p]


def eval_rows(rng, model_text, train, big):
    out = []
    pool = probes()
    for f in range(N_FEATURES):
        for v in pool:
            r = train[rng.integers(0, len(train))].copy()
            r[f] = v
            out.append(r)
    for v in pool:
        out.append(np.full(N_FEATURES, v, dtype=np.float32))
    for f, t in thresholds(model_text):
        if t != t or abs(t) == float("inf"):
            continue
        t0 = F32(t)
        near = {t0, np.nextafter(t0, F32(np.inf)), np.nextafter(t0, F32(-np.inf))}
        for v in near:
            r = train[rng.integers(0, len(train))].copy()
            r[f] = v
            out.append(r)
    if big:
        for f in range(N_FEATURES):
            for v in (np.inf, -np.inf):
                r = train[rng.integers(0, len(train))].copy()
                r[f] = v
                out.append(r)
    return np.array(out, dtype=np.float32)


def exact_model(text):
    """The model with every finite threshold rounded to the nearest f32, so that a row can hold
    exactly a threshold (the tool writes bin boundaries that are not f32 values), and the
    `tree_sizes` line rewritten to the new lengths of the trees."""
    def cut(m):
        vals = []
        for w in m.group(1).split():
            x = float(w)
            vals.append(w if x != x or abs(x) == float("inf") else repr(float(F32(x))))
        return "threshold=" + " ".join(vals)

    text = re.sub(r"^threshold=(.*)$", cut, text, flags=re.M)
    starts = [m.start() for m in re.finditer(r"^Tree=\d+\n", text, re.M)]
    bounds = starts + [text.index("end of trees")]
    sizes = " ".join(str(bounds[i + 1] - bounds[i]) for i in range(len(starts)))
    return re.sub(r"^tree_sizes=.*$", "tree_sizes=" + sizes, text, flags=re.M)


def run(conf):
    subprocess.run([TOOL, f"config={conf}"], cwd=HERE, check=True, stdout=subprocess.DEVNULL)


TRAIN = """task=train
boosting=gbdt
num_iterations={iters}
learning_rate=0.1
num_leaves={leaves}
min_data_in_leaf={leaf_min}
num_threads=1
deterministic=true
force_row_wise=true
seed=7
header=false
label_column=0
verbosity=-1
objective={objective}
{extra}data={name}.train.csv
output_model={name}.model.txt
"""

PRED = """task=predict
data={name}.eval.csv
header=false
label_column=0
input_model={name}.model.txt
output_result={name}.{kind}.txt
predict_raw_score={raw}
num_threads=1
verbosity=-1
precise_float_parser=true
"""

MODELS = [
    ("edge_nan", "binary", "", False, 20, 8),
    ("edge_zero", "binary", "zero_as_missing=true\n", False, 20, 8),
    ("edge_none", "regression", "use_missing=false\n", False, 20, 8),
    ("bigvals", "regression", "", True, 40, 31),
]

for name, objective, extra, big, iters, leaves in MODELS:
    rng = np.random.default_rng(20261219 + len(name))
    train = train_rows(rng, 600, big)
    kind = "binary" if objective == "binary" else "reg"
    write_csv(HERE / f"{name}.train.csv", train, labels_of(train, kind))
    (HERE / f"{name}.train.conf").write_text(
        TRAIN.format(name=name, objective=objective, extra=extra, iters=iters, leaves=leaves,
                           leaf_min=3 if big else 5),
        newline="\n")
    run(f"{name}.train.conf")
    rows = eval_rows(rng, (HERE / f"{name}.model.txt").read_text(), train, big)
    write_csv(HERE / f"{name}.eval.csv", rows)
    for kind_, raw in (("out", "false"), ("raw", "true")):
        (HERE / f"{name}.pred.{kind_}.conf").write_text(
            PRED.format(name=name, kind=kind_, raw=raw), newline="\n")
        run(f"{name}.pred.{kind_}.conf")
    if name.startswith("edge_"):
        (HERE / f"{name}_exact.model.txt").write_text(
            exact_model((HERE / f"{name}.model.txt").read_text()), newline="\n")
        for kind_, raw in (("out", "false"), ("raw", "true")):
            conf = PRED.format(name=name, kind=kind_, raw=raw)
            conf = conf.replace(f"input_model={name}.model.txt", f"input_model={name}_exact.model.txt")
            conf = conf.replace(f"output_result={name}.", f"output_result={name}_exact.")
            (HERE / f"{name}_exact.pred.{kind_}.conf").write_text(conf, newline="\n")
            run(f"{name}_exact.pred.{kind_}.conf")
    print(name, len(rows), "rows")
