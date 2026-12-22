#!/usr/bin/env bash
# Failure diagnostics for the build, QEMU, image and kernel lanes.
#
#   tools/ci/ci-diag.sh init DIR LANE          manifest.json, logs/
#   tools/ci/ci-diag.sh run DIR LABEL -- CMD   run CMD, log to logs/NN-LABEL.log
#   tools/ci/ci-diag.sh versions DIR           tool-versions.txt
#   tools/ci/ci-diag.sh summary DIR            stage table; failing stage's tail
#
# `init` runs first, before anything is installed, so DIR always holds a
# manifest and the upload step never fails with "no files found" on top of
# the real failure. `run` keeps each stage's full output in its own file and
# appends `index, label, exit, seconds, start` to stages.tsv; it returns the
# command's own exit status. `versions` and `summary` never fail the job:
# they only describe it. `summary` names the first failing stage and the
# last `== step` heading its log reached, and prints the end of that log to
# the job summary and as an error annotation.
set -uo pipefail

usage() { sed -n '2,7p' "$0" >&2; exit 2; }
[[ $# -ge 2 ]] || usage
cmd="$1" dir="$2"
shift 2

case "$cmd" in
init)
  [[ $# -eq 1 ]] || usage
  mkdir -p "$dir/logs"
  : > "$dir/stages.tsv"
  python3 -I - "$1" > "$dir/manifest.json" <<'PY'
import json, os, sys, time
e = os.environ.get
print(json.dumps({
    "lane": sys.argv[1],
    "record_kind": "ci-diagnostics",
    "trust": "untrusted CI output (docs/adr/0005)",
    "repository": e("GITHUB_REPOSITORY"),
    "sha": e("GITHUB_SHA"),
    "ref": e("GITHUB_REF"),
    "event": e("GITHUB_EVENT_NAME"),
    "workflow": e("GITHUB_WORKFLOW"),
    "job": e("GITHUB_JOB"),
    "run_id": e("GITHUB_RUN_ID"),
    "run_attempt": e("GITHUB_RUN_ATTEMPT"),
    "runner_os": e("RUNNER_OS"),
    "runner_arch": e("RUNNER_ARCH"),
    "image_os": e("ImageOS"),
    "image_version": e("ImageVersion"),
    "started_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
}, indent=2))
PY
  echo "ci-diag: $1 diagnostics in $dir"
  ;;

run)
  [[ $# -ge 3 && "$2" == "--" ]] || usage
  label="$1"
  shift 2
  mkdir -p "$dir/logs"
  n=$(($(wc -l < "$dir/stages.tsv" 2>/dev/null || echo 0) + 1))
  log="$dir/logs/$(printf '%02d' "$n")-$label.log"
  start_utc="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  t0=$(date +%s)
  echo "ci-diag: stage $label: $*"
  "$@" 2>&1 | tee "$log"
  status=${PIPESTATUS[0]}
  secs=$(($(date +%s) - t0))
  printf '%s\t%s\t%s\t%s\t%s\n' "$n" "$label" "$status" "$secs" "$start_utc" >> "$dir/stages.tsv"
  echo "ci-diag: stage $label: exit $status in ${secs}s"
  exit "$status"
  ;;

versions)
  out="$dir/tool-versions.txt"
  mkdir -p "$dir"
  {
    v() {
      local name="$1" o
      shift
      if o="$("$@" 2>/dev/null)" && [[ -n "$o" ]]; then
        printf '%-22s %s\n' "$name" "${o%%$'\n'*}"
      else
        printf '%-22s (not available)\n' "$name"
      fi
    }
    v "rustup active" rustup show active-toolchain
    v "rustc" rustc --version
    v "cargo" cargo --version
    v "python3" python3 --version
    v "qemu-system-x86_64" qemu-system-x86_64 --version
    for p in qemu-system-x86 ovmf seabios; do
      # shellcheck disable=SC2016 # dpkg-query's own format syntax
      v "dpkg $p" dpkg-query -W -f '${Version}\n' "$p"
    done
    for f in /usr/share/OVMF/OVMF_CODE_4M.fd /usr/share/seabios/bios-256k.bin; do
      v "sha256 ${f##*/}" sha256sum "$f"
    done
    v "kernel" uname -sr
  } > "$out"
  cat "$out"
  ;;

summary)
  sum="${GITHUB_STEP_SUMMARY:-/dev/null}"
  tsv="$dir/stages.tsv"
  {
    echo "### CI stages ($(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["lane"])' "$dir/manifest.json" 2>/dev/null || echo "?"))"
    echo
    echo "| # | Stage | Exit | Seconds |"
    echo "|---|---|---|---|"
    if [[ -s "$tsv" ]]; then
      while IFS=$'\t' read -r n label status secs _; do
        echo "| $n | $label | $status | $secs |"
      done < "$tsv"
    else
      echo "| — | no stage ran | — | — |"
    fi
  } | tee -a "$sum"
  first="$(awk -F'\t' '$3 != 0 { print $1 "\t" $2; exit }' "$tsv" 2>/dev/null)"
  if [[ -n "$first" ]]; then
    n="${first%%$'\t'*}" label="${first#*$'\t'}"
    log="$dir/logs/$(printf '%02d' "$n")-$label.log"
    last_step="$(grep -E '^== ' "$log" 2>/dev/null | tail -n 1 | sed 's/^== //')"
    where="stage $label${last_step:+, last step: $last_step}"
    echo "::error title=First failing stage::$where (log: logs/${log##*/})"
    {
      echo
      echo "First failing $where. End of logs/${log##*/}:"
      echo
      echo '```'
      tail -n 40 "$log" 2>/dev/null
      echo '```'
    } | tee -a "$sum"
  fi
  exit 0
  ;;

*) usage ;;
esac
