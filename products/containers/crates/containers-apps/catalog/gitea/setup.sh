#!/bin/sh
set -eu

if [ "$(id -u)" = 0 ]; then
  echo 'keel: the installation does not run as root' >&2
  exit 1
fi

: "${KEEL_ADMIN_LOGIN:?}" "${KEEL_ADMIN_EMAIL:?}" "${KEEL_ADMIN_PASSWORD:?}"

gitea migrate >/dev/null
admins=$(gitea admin user list --admin)
if printf '%s\n' "$admins" | awk -v name="$KEEL_ADMIN_LOGIN" 'NR > 1 && tolower($2) == tolower(name) { found = 1 } END { exit !found }'; then
  exit 0
fi
printf '%s\n' "$KEEL_ADMIN_PASSWORD" |
  gitea admin user create --admin --must-change-password=false \
    --username "$KEEL_ADMIN_LOGIN" --email "$KEEL_ADMIN_EMAIL" --password-file -
