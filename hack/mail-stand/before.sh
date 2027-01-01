# shellcheck shell=bash
# shellcheck disable=SC2034
OFFER=/srv/mail-stand
BEFORE_PORT=8475
CONFIG=/etc/keel/config.yaml
REQUEST=/var/lib/keel/update.request
DROP_IN_DIR=/etc/systemd/system/keel-update.service.d
AFTER=
TASK=
ANSWER=

runs() { [ "$("$KEEL" --version)" = "keel $1" ]; }
offers_the_release_before() {
  curl -fsS -m 5 -o work/manifest.json "http://127.0.0.1:$BEFORE_PORT/versions/$BEFORE/manifest.json"
}
installs_the_release_before() {
  systemd-run --quiet --unit=stand-before /usr/bin/python3 -I -m http.server \
    --bind 127.0.0.1 --directory "$PWD/before" "$BEFORE_PORT" || return 1
  eventually 30 offers_the_release_before || return 1
  install_keel install-before.sh --channel beta --version "$BEFORE" \
    --channel-url "http://127.0.0.1:$BEFORE_PORT" --insecure-rehearsal-channel \
    && forgets_the_offer && runs "$BEFORE"
}
panel_answers() { ctl keel.component.list | jq -e 'has("data")'; }
forgets_the_offer() {
  systemctl stop stand-before.service || return 1
  sed -i '/^update:$/,/^  insecure_rehearsal_channel: true$/d' "$CONFIG" || return 1
  log "config.yaml: $(cat "$CONFIG")"
  ! grep -E 'update:|channel' "$CONFIG" \
    && systemctl restart keel.service && eventually 120 panel_answers
}

shows_the_end_of_the_installer() {
  echo "the last lines of the installer of keel $BEFORE:"
  tail -n 40 work/install.log
}

is_updated() {
  local pid
  pid=$(systemctl show --value --property MainPID keel.service)
  runs "$AFTER" && [ "$(readlink "/proc/$pid/exe")" = "/opt/keel/versions/$AFTER/keel" ] \
    && [ "$(systemctl is-active keel-update.service)" = inactive ] \
    && panel_answers
}
updates() {
  mkdir -p "$DROP_IN_DIR" "$OFFER"
  mv channel release.pub "$OFFER/"
  cat >"$DROP_IN_DIR/stand.conf" <<EOF
[Service]
ExecStart=
ExecStart=$KEEL privileged update --from-request --channel-url file://$OFFER/channel --release-key $OFFER/release.pub
EOF
  systemctl daemon-reload
  jq -cn --arg version "$AFTER" '{version: $version, channel: "beta", requested_by: "mail-stand"}' \
    | runuser -u keel -- tee "$REQUEST.tmp" || return 1
  runuser -u keel -- mv "$REQUEST.tmp" "$REQUEST" || return 1
  eventually 300 is_updated
}

turn_on() {
  ANSWER=$(ctl keel.component.on 'ids=["hosting.mail"]') || true
  log "keel.component.on: $ANSWER"
  TASK=$(jq -r '.data.task.id // empty' <<<"$ANSWER")
  [ -n "$TASK" ]
}
task_is_over() {
  case $(ctl task.get "id=$TASK" | jq -r '.data.state') in
    done|failed|cancelled) ;;
    *) return 1 ;;
  esac
}
task_said() {
  local told
  told=$(ctl task.get "id=$TASK") || true
  log "task.get: $told"
  jq -e "$1" <<<"$told"
}
have_arrived() {
  local number=$1
  while [ "$number" -le "$NUMBER" ]; do
    grep -rqlxF "Subject: stand letter $number" "$MAIL"/*/Maildir/new || return 1
    number=$((number + 1))
  done
}
finished() {
  local number=$1 what=$2 first=$((NUMBER + 1)) deadline=$((SECONDS + 900))
  cp -p "$POLICY" work/agent.yaml
  must "$number" "Turn on of the unfinished Mail$what" "it starts a task" "there is no task" turn_on \
    || return 1
  until task_is_over || [ "$SECONDS" -ge "$deadline" ]; do
    mail_of_a
    sleep 2
  done
  must "$number" "the task that finishes Mail$what" "it ends well" "it does not" \
    task_said '.data.state == "done"' || return 1
  if eventually "$BOUND" have_arrived "$first"; then
    ok "$number" "the letters sent during that task" \
      "all $((NUMBER - first + 1)) arrive"
  else
    fail "$number" "the letters sent during that task" \
      "some of $((NUMBER - first + 1)) do not"
  fi
}

repeats_quietly() {
  snapshot >out/before
  ANSWER=$(ctl keel.component.on 'ids=["hosting.mail"]') || return 1
  log "keel.component.on again: $ANSWER"
  jq -e '.data.changed == false and (.data | has("task") | not)' <<<"$ANSWER" && is_as_it_was
}
