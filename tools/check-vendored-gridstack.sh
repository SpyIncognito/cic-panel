#!/usr/bin/env bash
# Checks the vendored gridstack against the SHA-256 sums in its VERSION file and, given
# Hardpoint's copy, that both record the same files and sums.
# Usage: tools/check-vendored-gridstack.sh [hardpoint-repo]
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
dir="$root/crates/cic-relay/static/vendor/gridstack"
sums() { sed -n '/^sha256:$/,$p' "$1" | tail -n +2; }

(cd "$dir" && sums VERSION | sha256sum --check --strict)
if [[ -n "${1:-}" ]]; then
  theirs="$1/pages/vendor/gridstack/VERSION"
  diff <(sums "$dir/VERSION") <(sums "$theirs")
  echo "the same files and sums as $theirs"
fi
