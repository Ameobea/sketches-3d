#!/usr/bin/env bash
# Optimize wasm module(s) in place. Writes to a unique temp file, validates it,
# then atomically renames into place — so a concurrent build, dev-server rebuild,
# or interrupted run can't leave a truncated / stale-tail blob (the failure that
# shipped a corrupt geoscript_analysis to prod). Invalid output fails the build.
set -euo pipefail

# WASM_OPT_MODE=prod (default): the full -O4 pipeline; perf: the same passes for local builds; dev:
# -O2 minus constraint-analysis, ~1/4 the time. Measurements in docs/wasm-opt-tuning.md.
# --strip-dwarf must precede -O: with -g set, binaryen silently skips every DWARF-invalidating pass
# while DWARF sections are present (raw cargo blobs).
feats=(--enable-simd --enable-nontrapping-float-to-int --enable-bulk-memory --enable-threads)
mode="${WASM_OPT_MODE:-prod}"
case "$mode" in
  prod | perf) flags=(-g --strip-dwarf -O4 "${feats[@]}" --precompute-propagate) ;;
  dev) flags=(-g --strip-dwarf -O2 "${feats[@]}" --skip-pass=constraint-analysis) ;;
  *) echo "optimize-wasm.sh: unknown WASM_OPT_MODE=$mode" >&2; exit 1 ;;
esac

for f in "$@"; do
  tmp="$(mktemp "${f}.XXXXXX")"
  trap 'rm -f "$tmp"' EXIT
  wasm-opt "$f" "${flags[@]}" -o "$tmp"
  # What ships gets an independent validator; local builds a binaryen re-read, which catches the
  # same truncated / mistyped output in ~0.4s against wabt's single-threaded ~2.8s.
  if [ "$mode" = prod ]; then
    wasm-validate --enable-threads "$tmp"
  else
    wasm-opt "$tmp" "${feats[@]}" -o /dev/null
  fi
  mv -f "$tmp" "$f"
  trap - EXIT
done
