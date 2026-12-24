#!/usr/bin/env bash
# Checks that every pinned container image uses the same tag everywhere in the repository.
#
# Dependabot updates the tags in compose.yaml and Dockerfiles (the "tracked" files), but not the
# copies in integration-test code or in workflow `services:`, which have to be pinned separately.
# This script fails when a copy differs from its tracked tag. With --fix, it rewrites the copies to
# match instead (the Dependabot workflow runs it that way on Dependabot PRs).
#
# Usage: scripts/check-image-pins.sh [--fix]
set -euo pipefail
cd "$(dirname "$0")/.."

# Images to keep in sync.
IMAGES=(postgres valkey/valkey openfga/openfga openfga/cli ghcr.io/amacneil/dbmate redocly/cli)
# Files Dependabot updates: the source of truth for each image's tag.
TRACKED=(compose.yaml fga/provision/Dockerfile db/Dockerfile)
# Files and directories holding copies that Dependabot can't see.
COPIES=(tests .github/workflows)

fix=false
[[ "${1:-}" == "--fix" ]] && fix=true

# An image reference: the image name, not preceded by a name character, then a tag that starts
# with a digit, "v" or "latest" (so URLs such as postgres://postgres:admin@... don't match).
ref_pattern() { printf '(^|[^A-Za-z0-9._/-])%s:([0-9v][A-Za-z0-9._-]*|latest)' "${1//./\\.}"; }
tags_in() { grep -rhoE "$(ref_pattern "$1")" "${@:2}" 2>/dev/null | sed -E 's/.*:([^:]+)$/\1/' | sort -u; }

status=0
for image in "${IMAGES[@]}"; do
  mapfile -t tracked < <(tags_in "$image" "${TRACKED[@]}")
  mapfile -t copies < <(tags_in "$image" "${COPIES[@]}")
  if (( ${#tracked[@]} == 0 )); then
    if (( ${#copies[@]} > 0 )); then
      echo "error: $image is pinned in ${COPIES[*]} but in none of ${TRACKED[*]}" >&2
      status=1
    fi
    continue
  fi
  if (( ${#tracked[@]} > 1 )); then
    echo "error: $image has more than one tag in ${TRACKED[*]}: ${tracked[*]}" >&2
    status=1
    continue
  fi
  want=${tracked[0]}
  for tag in "${copies[@]}"; do
    [[ "$tag" == "$want" ]] && continue
    if $fix; then
      mapfile -t files < <(grep -rlE "$(ref_pattern "$image")" "${COPIES[@]}")
      for f in "${files[@]}"; do
        sed -i -E "s#(^|[^A-Za-z0-9._/-])(${image//./\\.}):${tag//./\\.}([^A-Za-z0-9._-]|$)#\1\2:${want}\3#g" "$f"
      done
      echo "fixed: $image:$tag -> $image:$want"
    else
      echo "error: $image:$tag in ${COPIES[*]} differs from $image:$want in ${TRACKED[*]}" >&2
      grep -rnE "$(ref_pattern "$image"):?" "${COPIES[@]}" | grep -F ":$tag" | sed 's/^/  /' >&2 || true
      status=1
    fi
  done
done

if (( status == 0 )) && ! $fix; then
  echo "Image pins are consistent."
fi
exit "$status"
