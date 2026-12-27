#!/usr/bin/env bash
set -euo pipefail

if [ $# -ne 1 ]; then
  echo "usage: hack/changed-crates.sh <base>" >&2
  exit 2
fi

cd "$(git rev-parse --show-toplevel)"

changed=$(git -c core.quotePath=false diff --name-only --no-renames "$1...HEAD")
metadata=$(cargo metadata --no-deps --format-version 1)

jq -r --arg changed "$changed" '
  (.workspace_root + "/") as $root
  | [.packages[] | {name, dir: (.manifest_path | ltrimstr($root) | rtrimstr("Cargo.toml"))}] as $crates
  | [
      $changed
      | split("\n")[]
      | . as $file
      | [$crates[] | select(.dir as $dir | $file | startswith($dir))]
      | max_by(.dir | length)
      | .name // empty
    ]
  | unique[]
' <<<"$metadata"
