#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

READER=products/import/reader/read-mgr5.py
MAX_LINES=1350
MAX_WIDTH=110
PYTHON=${KEEL_CHECK_IMPORT_PYTHON:-python3}

if [ $# -ne 0 ]; then
  echo "usage: hack/check-import-reader.sh" >&2
  echo "  runs the tests of the fixture builder and of the import reader, then checks that the reader" >&2
  echo "  stays within $MAX_LINES lines of at most $MAX_WIDTH characters" >&2
  exit 2
fi

export PYTHONDONTWRITEBYTECODE=1
"$PYTHON" --version
"$PYTHON" products/import/tests/fixtures/test_build.py
"$PYTHON" products/import/reader/test_reader.py

lines=$(wc -l < "$READER" | tr -d '[:space:]')
wide=$(awk -v max="$MAX_WIDTH" 'length($0) > max { n++ } END { print n + 0 }' "$READER")
echo "$READER: $lines lines, $wide longer than $MAX_WIDTH characters"
if [ "$lines" -gt "$MAX_LINES" ] || [ "$wide" -gt 0 ]; then
  echo "check-import-reader.sh: $READER must stay within $MAX_LINES lines of at most $MAX_WIDTH characters" >&2
  exit 1
fi
