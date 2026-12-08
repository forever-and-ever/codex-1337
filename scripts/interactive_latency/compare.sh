#!/bin/sh
# Two simultaneous Slurm ranks exchange binaries each round. Each invocation owns a fresh home.
set -eu
: "${SLURM_PROCID:?launch two ranks through Slurm}"
test "$SLURM_NTASKS" = 2
test "$#" = 3 || { echo "usage: compare.sh BASELINE CANDIDATE EMPTY_RESULTS_DIR" >&2; exit 2; }
run=$(dirname -- "$0")/run.sh
dir=$3
test -d "$dir"
set -C
for turns in 160 640 16; do
  for round in 0 1 2 3; do
    if [ "$(((round + SLURM_PROCID) % 2))" -eq 0 ]; then
      arm=baseline binary=$1
    else
      arm=candidate binary=$2
    fi
    PROBE_TURNS=$turns "$run" "$binary" >"$dir/$turns-$round-$SLURM_PROCID-$arm.json"
  done
done
