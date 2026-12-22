#!/usr/bin/env bash
# LightGBM command line training and scoring for stage 2 (DESIGN 4.8.5), one model per event.
#
# Run once against a seeded export on a machine that had the LightGBM 4.7.0 executable
# (tests/features.rs, seeded_export_trains_with_the_recipe). It has not been run on a real log,
# because none exists yet: a model this script writes from seeded data says nothing about users.
#
# Usage: train.sh <data dir> <output dir>
#   <data dir> holds train.csv, valid.csv and test.csv written by `sn-eval export-features`.
#   <output dir> receives model_<event>.txt (the text model that sn-rank loads) and
#   score_<event>.txt (the probability the model gives each row of test.csv, in row order).
# Set LIGHTGBM to the path of the executable when it is not on PATH.
#
# Each event gets its own data files made of the 13 FEATURES_V1 columns followed by that event's
# label, so a model's feature i is FEATURES_V1[i] and nothing else: the identity columns and the
# other labels are not in the model at all. The save event has no feature in the first public
# version, so it has no positive row and no model: its weight stays 0 (DESIGN 4.8.5).
set -euo pipefail

LIGHTGBM="${LIGHTGBM:-lightgbm}"
DATA_DIR="${1:?usage: train.sh <data dir> <output dir>}"
OUT_DIR="${2:?usage: train.sh <data dir> <output dir>}"
HERE="$(cd "$(dirname "$0")" && pwd)"

FIRST_FEATURE="age_hours"
LAST_FEATURE="position"
EVENTS="completed rewatch shared commented fast_skip not_interested"

# The 1 based position of a column name in the header of train.csv.
column() {
  local i=1 name
  IFS=, read -ra names < "$DATA_DIR/train.csv"
  for name in "${names[@]}"; do
    if [ "$name" = "$1" ]; then
      echo "$i"
      return
    fi
    i=$((i + 1))
  done
  echo "no column $1 in $DATA_DIR/train.csv" >&2
  exit 1
}

mkdir -p "$OUT_DIR"
first="$(column "$FIRST_FEATURE")"
last="$(column "$LAST_FEATURE")"
for event in $EVENTS; do
  label="$(column "$event")"
  for split in train valid test; do
    cut -d, -f"$first-$last,$label" "$DATA_DIR/$split.csv" > "$OUT_DIR/${event}_$split.csv"
  done

  "$LIGHTGBM" config="$HERE/lightgbm.conf" \
    data="$OUT_DIR/${event}_train.csv" valid="$OUT_DIR/${event}_valid.csv" \
    label_column="name:$event" \
    output_model="$OUT_DIR/model_$event.txt"

  "$LIGHTGBM" task=predict header=true \
    data="$OUT_DIR/${event}_test.csv" input_model="$OUT_DIR/model_$event.txt" \
    label_column="name:$event" \
    output_result="$OUT_DIR/score_$event.txt"
done
