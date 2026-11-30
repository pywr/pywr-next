#!/usr/bin/env bash
#
# The short benchmarks to run while working on the interior point solvers.
#
#   pywr-core/benches/ipm-dev.sh save <name>      Run the benchmarks and save them as the baseline <name>.
#   pywr-core/benches/ipm-dev.sh compare <name>   Run the benchmarks and compare them to the baseline <name>.
#
# Three benchmarks are run: the solver kernels on their own (ipm-simd and ipm-ocl), and the
# `random-models-ipm-dev` group of whole model runs. The timings are kept by criterion under
# `target/criterion`. The iteration counts and the comparison with Clp are written to
# `target/ipm-dev/`, with a log of the whole run. Both are in `$CARGO_TARGET_DIR` if it is set.
#
# Set IPM_BENCH_FEATURES to change the solvers, e.g. `IPM_BENCH_FEATURES=ipm-simd` on a machine
# without OpenCL.

set -euo pipefail

MODE="${1:-}"
NAME="${2:-}"

case "${MODE}" in
  save) CRITERION_ARGS=(--save-baseline "${NAME}"); OUT_NAME="${NAME}" ;;
  compare) CRITERION_ARGS=(--baseline-lenient "${NAME}"); OUT_NAME="${NAME}-compare" ;;
  *) MODE="" ;;
esac

if [[ -z "${MODE}" || -z "${NAME}" ]]; then
  echo "usage: $0 save|compare <name>" >&2
  exit 1
fi

# Run from the root of the workspace.
cd "$(dirname "$0")/../.."

FEATURES="${IPM_BENCH_FEATURES:-ipm-simd,ipm-ocl}"
# The output directory is made absolute because the benchmarks run in their packages' directories.
mkdir -p "${CARGO_TARGET_DIR:-target}/ipm-dev"
ODIR="$(cd "${CARGO_TARGET_DIR:-target}/ipm-dev" && pwd)"

export PYWR_BENCH_STATS="${ODIR}/${OUT_NAME}.jsonl"
rm -f "${PYWR_BENCH_STATS}"

{
  if [[ ",${FEATURES}," == *",ipm-simd,"* ]]; then
    cargo bench -p ipm-simd --bench kernel -- "${CRITERION_ARGS[@]}"
  fi

  if [[ ",${FEATURES}," == *",ipm-ocl,"* ]]; then
    cargo bench -p ipm-ocl --bench kernel -- "${CRITERION_ARGS[@]}"
  fi

  # `--bench` is given so the library's own tests are not built; they need the `pyo3` feature.
  cargo bench -p pywr-core --no-default-features --features "clp,${FEATURES}" --bench random_models -- \
    random-models-ipm-dev "${CRITERION_ARGS[@]}"
} 2>&1 | tee "${ODIR}/${OUT_NAME}.log"

echo "Statistics written to ${PYWR_BENCH_STATS}"
