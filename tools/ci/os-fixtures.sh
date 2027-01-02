#!/usr/bin/env bash
# KOS-012: check the pilot-a1 fixtures. Run by .github/workflows/os-fixtures.yml
# and runnable locally from the repository root.
#
#   1. verify: every imported byte matches SHA256SUMS and the upstream
#      manifest; the PIN constants match; the digest report is current.
#   2. compare-upstream: fetch FZKML/fzkml at the pinned commit and check that
#      every committed file is byte-identical to it.
#   3. negative cases: every byte change, deletion, addition, PIN change and a
#      consistent forgery is rejected (tools/ci/fixtures-negative.sh).
#   4. hosted-baseline comparison cases: timing noise is ignored, any change
#      in result, counts, tests, commit or toolchain is rejected
#      (tools/ci/baseline-negative.sh; offline).
#   5. tests of the G3 comparison (tools/conformance/; KOS-316; offline). They
#      run no verifier.
#
#   tools/ci/os-fixtures.sh [UPSTREAM_GIT_DIR]
#
# Without UPSTREAM_GIT_DIR the pinned commit is fetched into a temporary
# directory (needs network access to github.com).
set -euo pipefail

summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
tool=(python3 -I tools/fixtures/pilot_a1.py)
repository="$(sed -n 's/^repository=//p' fixtures/pilot-a1/PIN)"
commit="$(sed -n 's/^commit=//p' fixtures/pilot-a1/PIN)"

echo "== verify"
"${tool[@]}" verify

upstream="${1:-}"
if [[ -z "$upstream" ]]; then
  upstream="$(mktemp -d)"
  trap 'rm -rf "$upstream"' EXIT
  echo
  echo "== fetching $repository at $commit"
  git -C "$upstream" init -q
  git -C "$upstream" fetch -q --depth 1 "$repository" "$commit"
fi

echo
echo "== compare-upstream"
"${tool[@]}" compare-upstream "$upstream"

{
  echo "## pilot-a1 fixtures"
  echo
  echo "- Pin: $repository at \`$commit\`"
  echo "- \`verify\`: ok; \`compare-upstream\`: ok (byte-identical to the pinned commit)"
  echo
} >>"$summary"
cat fixtures/pilot-a1/DIGEST-REPORT.md >>"$summary"

echo
tools/ci/fixtures-negative.sh "$upstream"

echo
tools/ci/baseline-negative.sh

echo
echo "== tests of the G3 comparison"
python3 -I -m unittest discover -s tools/conformance -p 'test_*.py'
