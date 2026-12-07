#!/usr/bin/env bash
# Prepend the unreleased changes to CHANGELOG.md as a new release section.
#
# Existing entries (including any manual edits) are left untouched. The new
# release's tag is required, e.g. `./gen-changelog.sh v2.0.0-rc5`, because
# git-cliff's --bump mis-handles pre-releases.

set -euo pipefail

if [[ $# -ne 1 ]]; then
    echo "Usage: $0 <tag>  (e.g. $0 v2.0.0-rc5)" >&2
    exit 2
fi

git-cliff --unreleased --tag "$1" --prepend CHANGELOG.md
