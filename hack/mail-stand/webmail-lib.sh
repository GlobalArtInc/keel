# shellcheck shell=bash
# shellcheck disable=SC2034
PANEL=mail.stand.test:1500
CLIENT=keel-webmail.service
CLIENT_SOCKET=/run/keel-webmail/http.sock
MAIL_SOCKET=/run/keel-mail/imap.sock
CLIENT_DROP_IN=/etc/dovecot/conf.d/91-keel-panel-webmail.conf
PENALTY=/run/dovecot/anvil-auth-penalty
REFUSAL_POLICY="default-src 'none'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'; sandbox"
PANEL_POLICY="default-src https://$PANEL/webmail/; script-src https://$PANEL/webmail/;"
JAR=work/browser.jar
BOX=
ABOUT=

LETTER_OF_THE_PAGE=work/to-send.json
PIECE=524288
UPLOAD=

READER=box@beta.test
OTHER=desk@alpha.test
ADDED=
BOTH='[["box@beta.test",true,false,["info@beta.test"]],["desk@alpha.test",false,false,["sales@alpha.test"]]]'

client_process() { systemctl show --value --property MainPID "$CLIENT"; }
at_the_panel() { curl -sSk --max-time 45 --resolve "$PANEL:127.0.0.1" "$@"; }
browse() {
  local name=$1 path=$2
  shift 2
  rm -f "work/$name.head" "work/$name.body"
  at_the_panel -b "$JAR" -c "$JAR" -D "work/$name.head" -o "work/$name.body" -w '%{http_code}' "$@" \
    "https://$PANEL/webmail$path"
}
is_answered() {
  local wanted=$1 name=$2 status
  shift
  status=$(browse "$@") || true
  log "/webmail$2: $status"
  [ "$status" = "$wanted" ] || { cat "work/$name.head" "work/$name.body"; return 1; }
}
from_the_page() {
  local wanted=$1 name=$2 path=$3
  shift 3
  is_answered "$wanted" "$name" "$path" -X POST -H "Origin: https://$PANEL" -H 'X-Keel-Mail: 1' "$@"
}
header_of() { sed -n "s/^$2: \(.*\)\r\$/\1/Ip" "work/$1.head"; }

signs_in_the_browser() {
  rm -f "$JAR"
  jq -cn --arg login "$1" --arg password "${PASSWORDS[$1]}" '$ARGS.named' >work/sign-in.json
  from_the_page 200 signed /api/sign-in -H 'Content-Type: application/json' \
    --data @work/sign-in.json || return 1
  BOX=$(jq -er .box work/signed.body)
}
is_signed_in() { is_answered 200 me /api/me "$@"; }
finds() {
  is_answered 200 list "/api/m/$BOX/letters?folder=INBOX" || return 1
  ABOUT=$(jq -er --arg subject "$1" '.uidValidity as $validity
    | first(.letters[] | select(.subject == $subject))
    | "folder=INBOX&uidValidity=\($validity)&uid=\(.uid)"' work/list.body)
}
opens() {
  finds "$1" && is_answered 200 letter "/api/m/$BOX/letter?$ABOUT" \
    && is_answered 200 text "/api/m/$BOX/letter/body?$ABOUT"
}

as_the_client() {
  nsenter --target "$(client_process)" --mount --net -- \
    setpriv --reuid keel-webmail --regid keel-webmail --clear-groups -- "$@"
}
writes_at_the_page() {
  local to=$1 files=${2:-[]} from=${3:-} number
  NUMBER=$((NUMBER + 1))
  SUBJECT="stand letter $NUMBER"
  STARTED=$SECONDS
  LETTER=
  number=$(openssl rand -base64 16 | tr '+/' '-_' | tr -d '=')
  jq -cn --arg number "$number" --arg to "$to" --arg subject "$SUBJECT" --argjson uploads "$files" --arg from "$from" \
    '{number: $number, to: [{address: $to}], subject: $subject, text: "Written at the page.", uploads: $uploads}
      + if $from == "" then {} else {from: $from} end' >"$LETTER_OF_THE_PAGE"
}
hands_over() {
  local wanted=$1
  from_the_page "$wanted" sent "/api/m/$BOX/send" -H 'Content-Type: application/json' \
    --data-binary "@$LETTER_OF_THE_PAGE"
}
is_sent() {
  local state=sending tries
  for tries in 1 2 3 4 5 6; do
    hands_over 200 && state=$(jq -er .state work/sent.body) || return 1
    echo "$state after $tries tries"
    [ "$state" = sending ] || break
  done
  [ "$state" = sent ]
}
is_sent_from_the_page() { writes_at_the_page "$@" && is_sent && eventually "$PROMPT" arrived; }
is_not_sent() { hands_over "$1" && jq -e --arg code "$2" '.code == $code' work/sent.body; }
has_a_copy() {
  is_answered 200 copies "/api/m/$BOX/letters?folder=Sent" \
    && [ "$(jq --arg subject "$SUBJECT" '[.letters[] | select(.subject == $subject)] | length' \
      work/copies.body)" = 1 ]
}
came_once() {
  [ "$(grep -rlxF "Subject: $SUBJECT" "$MAIL"/*/Maildir/new "$MAIL"/*/Maildir/cur | wc -l)" = 1 ]
}
uploads() {
  local file=$1 size received=0 before
  size=$(stat -c %s "$file") || return 1
  from_the_page 200 upload "/api/m/$BOX/uploads" -H 'Content-Type: application/json' \
    --data "$(jq -cn --arg name "${file##*/}" --argjson size "$size" \
      '{name: $name, type: "application/octet-stream", size: $size}')" || return 1
  UPLOAD=$(jq -er .upload work/upload.body) || return 1
  while [ "$received" -lt "$size" ]; do
    before=$received
    dd "if=$file" of=work/piece "bs=$PIECE" "skip=$((received / PIECE))" count=1 status=none \
      && from_the_page 200 upload "/api/m/$BOX/uploads/$UPLOAD?from=$received" \
        -H 'Content-Type: application/octet-stream' --data-binary @work/piece \
      && received=$(jq -er .received work/upload.body) && [ "$received" -gt "$before" ] || return 1
  done
}

keeps_its_settings() {
  from_the_page 200 settings "/api/m/$BOX/settings" -H 'Content-Type: application/json' \
    --data '{"name":"Reader of the stand"}' && has_its_settings
}
has_its_settings() {
  is_answered 200 settings "/api/m/$BOX/settings" \
    && jq -e '.name == "Reader of the stand"' work/settings.body
}
adds_the_other() {
  jq -cn --arg login "$OTHER" --arg password "${PASSWORDS[$OTHER]}" '$ARGS.named' >work/mailbox.json
  from_the_page 200 boxes /api/mailboxes -H 'Content-Type: application/json' \
    --data @work/mailbox.json && has_both
}
has_both() {
  is_answered 200 boxes /api/mailboxes || return 1
  ADDED=$(jq -er --arg address "$OTHER" '.mailboxes[] | select(.address == $address) | .box' \
    work/boxes.body) || { cat work/boxes.body; return 1; }
  is_answered 200 other "/api/m/$ADDED/letters?folder=INBOX" && is_answered 200 boxes /api/mailboxes \
    && cat work/boxes.body && jq -e --argjson both "$BOTH" \
      '.ring == "open" and [.mailboxes[] | [.address, .isMain, .needsPassword, .aliases]] == $both' \
      work/boxes.body
}
has_both_in_another_browser() { signs_in_the_browser "$READER" && has_both; }
is_from() {
  headers | grep -i '^from:'
  [ "$(headers | grep -ci '^from:')" = 1 ] && headers | grep -i '^from:' | grep -F "<$1>"
}
is_sent_by_the_other() {
  local BOX=$ADDED from=$1
  is_sent_from_the_page desk@beta.test '[]' "$from" && is_from "$from" && has_a_copy
}
may_not_write_as() {
  local BOX=$ADDED from=$1
  writes_at_the_page desk@beta.test '[]' "$from" && is_not_sent 422 sender_refused && ! arrived
}
keeps_to_its_addresses() { may_not_write_as box@alpha.test && may_not_write_as "$READER"; }
reads_several() {
  local number=$1
  verdict "$number" "the settings of the mailbox" "kept" "they are not" keeps_its_settings
  must "$number" "$OTHER, added by the person who reads $READER" \
    "read in the same session, and the aliases of both are known" "it is not so" adds_the_other || return 1
  verdict "$number" "a letter written from the added mailbox" \
    "it arrives from that address, with a copy in Sent of that mailbox" "it is not so" \
    is_sent_by_the_other "$OTHER"
  verdict "$number" "a letter from an alias of it" "the same" "it is not so" \
    is_sent_by_the_other sales@alpha.test
  verdict "$number" "a letter from it as the mailbox beside it, and as $READER" \
    "refused, and nothing is sent" "it is not so" keeps_to_its_addresses
  verdict "$number" "the same person in another browser" \
    "both mailboxes are there, and the password of the first is enough" "they are not" \
    has_both_in_another_browser
}

mail_as_it_is() {
  doveconf -n || return 1
  find /etc/dovecot /etc/postfix -type f -not -name '*.db' -not -path '/etc/postfix/keel/*' \
    -printf '%p %u:%g %m ' -exec sha256sum {} \; | sort
  systemctl show --property Id,MainPID,ExecMainStartTimestampMonotonic dovecot.service
}
is_kept() { mail_as_it_is >work/mail-before; }
is_the_same() { diff work/mail-before <(mail_as_it_is); }
works_as_before() {
  local number=$1
  expect_delivered "$number" "a letter of a program"
  verdict "$number" "the mailbox over IMAP" "it is read" "it is not" reads_mail box@beta.test
  works_from_mail_programs "$number"
}

is_away() {
  is_answered 503 away /api/me && [ "$(header_of away retry-after)" = 5 ] \
    && [ "$(header_of away cache-control)" = no-store ] \
    && [ "$(header_of away content-security-policy)" = "$REFUSAL_POLICY" ]
}
has_the_penalty() { python3 -I -c "$CONNECT" "$PENALTY"; }
has_no_penalty() { ! has_the_penalty && [ ! -e "$PENALTY" ]; }

leads_to_the_page() {
  is_answered 307 way '' && [ "$(header_of way location)" = /webmail/ ]
}
shows_the_page() {
  is_answered 200 page / || return 1
  is_bound_by_the_panel page \
    && grep -F "default-src 'none'; script-src 'self'; style-src 'self';" work/policy
}
is_bound_by_the_panel() {
  header_of "$1" content-security-policy | tee work/policy
  [ "$(wc -l <work/policy)" = 2 ] && grep -F "$PANEL_POLICY" work/policy \
    && [ "$(header_of "$1" cross-origin-opener-policy)" = same-origin ]
}
starts_its_program() {
  local script
  script=$(grep -oE 'main-[A-Z2-7]{8}\.js' work/page.body | head -n 1)
  [ -n "$script" ] && is_answered 200 script "/$script" && [ -s work/script.body ]
}
