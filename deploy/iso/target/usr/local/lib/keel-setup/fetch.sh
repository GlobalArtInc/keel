# shellcheck shell=bash
FETCH_STATUS=000

fetch_once() {
  local url=$1 file=$2 reason=$3 code=0
  shift 3
  FETCH_STATUS=$(curl -fsSL --proto '=https' --proto-redir '=https' "$@" -w '%{http_code}' -o "$file" "$url" 2>"$reason") || code=$?
  return "$code"
}

size_of() {
  if [ -f "$1" ]; then
    wc -c <"$1" | tr -d ' '
  else
    echo 0
  fi
}

fetch_resumed() {
  local url=$1 file=$2 reason=$3 had=0 have
  rm -f "$file"
  while ! fetch_once "$url" "$file" "$reason" -C -; do
    if [ "$FETCH_STATUS" = 416 ] && [ "$had" -gt 0 ]; then
      return 0
    fi
    have=$(size_of "$file")
    if [ "$have" -le "$had" ]; then
      return 1
    fi
    had=$have
  done
}
