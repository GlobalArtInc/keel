#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<EOF
usage: panel.sh

Runs inside the throwaway Debian 13 machine as root. run.sh puts beside it lib.sh, mail.sh and
bin/ with the keel binary of this tree and the directory deploy.

install.sh installs keel with the products dns and panel. Then the panel is asked for nothing but
what a person asks for: two accounts, and in each a zone, a hosting user, a site with PHP, a mail
domain and a mailbox. site-a owns alpha.test and site-b owns beta.test. The keys, their records and
the signing table are the work of the panel. Every signature is checked by dkimverify, which takes
the key from the BIND of the panel.

It says that the sites of both domains sign, that neither signs for the other, that a wrong DKIM
record is named together with the right one, that a user who is closed leaves the table before the
account of the system goes, that the agent alone, with the panel frozen, takes a number out of an old
table before it makes and before it removes an account, so its next owner does not sign for the domain
of the last one, that a restore of the panel brings the same keys back, that a
sealed key that does not open is replaced and told, and that a domain takes its key and its record
along.
EOF
}

case "${1:-}" in
  '') ;;
  -h|--help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

# shellcheck source=hack/mail-stand/mail.sh
. ./mail.sh

ARCHIVE=/var/lib/keel/backups/mail-stand.tar.zst
BEFORE_LOSS=
ALPHA=
BETA=

site_of() {
  local user=$1 domain=$2 php
  php=$(find /etc/php -mindepth 1 -maxdepth 1 -name '[0-9]*' -printf '%f\n' | sort -V | tail -n 1)
  made hosting.site.create "user=${USERS[$domain]}" "domain=$domain" "php=\"$php\"" || return 1
  runuser -u "$user" -- mkdir -p "/var/www/$user/$domain"
  runuser -u "$user" -- tee "/var/www/$user/$domain/ready.php" <<<'<?php echo "ready";' || return 1
  eventually 60 page_says "$domain" ready.php ready
}
page_says() {
  [ "$(curl -fsS -m 30 -H "Host: $1" "http://127.0.0.1/$2" 2>>"$STAND_LOG")" = "$3" ]
}
mail_by_site() {
  local user=$1 domain=$2 to=$3 page
  NUMBER=$((NUMBER + 1))
  SUBJECT="stand letter $NUMBER"
  STARTED=$SECONDS
  LETTER=
  page=letter-$NUMBER.php
  log "+ mail() of the site $domain to $to"
  printf "<?php echo mail('%s', '%s', 'The body of the letter.', 'From: %s') ? 'sent' : 'refused';\n" \
    "$to" "$SUBJECT" "web@$domain" \
    | runuser -u "$user" -- tee "/var/www/$user/$domain/$page" >>"$STAND_LOG"
  page_says "$domain" "$page" sent || true
}

sites() { site_of site-a alpha.test && site_of site-b beta.test; }
installed() {
  PRODUCTS=dns,panel
  must P1 "install.sh with the products dns and panel" "it ends well" "it does not" \
    install_keel bin/deploy/install.sh --binary "$PWD/bin/keel" || return 1
  must P2 "the BIND of the panel" "it is the resolver of the server" "it is not" asks_bind || return 1
  must P3 "two accounts, each with a zone, a user, a mail domain and a mailbox" "made by the panel" \
    "they are not" owners || return 1
  must P4 "a site with PHP in each account" "it answers" "it does not" sites || return 1
}

are_days() {
  local selector
  for selector in "$@"; do
    [[ $selector =~ ^keel20[0-9]{6}[0-9a-z]{3}$ ]] || return 1
  done
}
are_both_out() { record_is_out alpha.test "$ALPHA" && record_is_out beta.test "$BETA"; }
lists_both_as_signing() {
  ctl hosting.mail.domain.list | jq -e '[.data.data[].signing] == ["signing", "signing"]'
}
tells_no_secret() {
  local answer
  answer=$(ctl hosting.mail.key.get "id=${DOMAINS[alpha.test]}") || return 1
  log "hosting.mail.key.get: $answer"
  jq -e '.data.keys | length == 1 and (.[0] | (has("sealed") or has("publicKey")) | not)' <<<"$answer"
}
signs_by_itself() {
  must S1 "the keys and the table, with nobody asking for them" "there within 5 minutes" \
    "they are not" eventually 300 are_both_in_the_table || return 1
  ALPHA=$(selector_of alpha.test)
  BETA=$(selector_of beta.test)
  verdict S1 "the selectors" "the day the keys were made and a mark" "something else" are_days "$ALPHA" "$BETA"
  verdict S1 "the DKIM records in BIND" "the keys of the server" "others" are_both_out
  takes_effect S2 "the first letters of alpha.test" becomes_signed_by "$ALPHA"
  mail_by_site site-a alpha.test box@beta.test
  expect_signed S3 "the site of alpha.test writes to a mailbox of beta.test" alpha.test "$ALPHA"
  mail_by_site site-b beta.test box@alpha.test
  expect_signed S3 "the site of beta.test writes to a mailbox of alpha.test" beta.test "$BETA"
  mail_from root box@beta.test <<<'From: root@alpha.test' || true
  expect_signed S4 "alpha.test by uid 0" alpha.test "$ALPHA"
  mail_from site-a box@beta.test <<<'From: web@beta.test' || true
  expect_unsigned S5 "beta.test by the user of alpha.test"
  mail_from site-b box@alpha.test <<<'From: web@alpha.test' || true
  expect_unsigned S5 "alpha.test by the user of beta.test"
  verdict S6 "the list of the mail domains" "both sign" "it says something else" \
    eventually 90 lists_both_as_signing
  verdict S6 "the answer about the key" "no private and no sealed key" "there is one" tells_no_secret
}

row_of_dkim() {
  local row
  row=$(ctl hosting.mail.domain.check "id=${DOMAINS[alpha.test]}" \
    | jq -c '.data.rows[] | select(.record == "dkim")') || return 1
  log "the DKIM row of hosting.mail.domain.check: $row"
  jq -e --arg status "$1" --arg key "$2" \
    --arg expected "v=DKIM1; k=rsa; p=$(public_key alpha.test "$ALPHA")" \
    '.status == $status and (.key | endswith($key)) and .expected == $expected' <<<"$row"
}
dkim_records() {
  ctl dns.record.list "scope={\"zone_id\":\"${ZONES[alpha.test]}\"}" \
    | jq -r '.data.data[] | select(.name | endswith("._domainkey")) | .id'
}
takes_the_record_out() {
  local id
  for id in $(dkim_records); do
    ctl dns.record.delete "ids=[\"$id\"]" | jq -e '.data' || return 1
  done
}
puts_a_wrong_record() {
  takes_the_record_out && made dns.record.create "zone=${ZONES[alpha.test]}" type=TXT \
    "name=$ALPHA._domainkey" "value=v=DKIM1; k=rsa; p=QUJD"
}
publishes_again() {
  takes_the_record_out && ctl hosting.mail.record.publish "ids=[\"${DOMAINS[alpha.test]}\"]" \
    | jq -e '.data.added == 1' && eventually 60 record_is_out alpha.test "$ALPHA"
}
spoiled_record() {
  verdict C1 "the DKIM row of the check" "good, as far as the own DNS of the server can say" \
    "something else" row_of_dkim unknown .asked_itself
  must C2 "another key in the DKIM record" "placed" "it is not" puts_a_wrong_record || return 0
  verdict C2 "the DKIM row of the check then" "an error with the right value beside" "something else" \
    eventually 60 row_of_dkim error .dkim.wrong
  verdict C3 "the wrong record taken out and the records published" "the right one is back" \
    "it is not" publishes_again
  mail_by_site site-a alpha.test box@beta.test
  expect_signed C3 "a letter after that" alpha.test "$ALPHA"
}

leaves_before_its_account() {
  local uid=$1 user=$2 id=$3 deadline=$((SECONDS + 60))
  ctl hosting.user.delete "ids=[\"$id\"]" | jq -e '.data' || return 1
  while getent passwd "$user"; do
    [ "$SECONDS" -lt "$deadline" ] || return 1
    sleep 0.05
  done
  ! grep "^$uid:" "$TABLE"
}
puts_the_old_table_back() {
  install -o root -g "$FILTER" -m 0640 work/old-signers "$TABLE.new" && mv -f "$TABLE.new" "$TABLE"
}
gets_the_same_uid() {
  puts_the_old_table_back && grep "^$1:alpha\.test " "$TABLE" || return 1
  ask host.user.create '{"name": "site-d"}' \
    && jq -e --argjson uid "$1" '.ok and .data.created and .data.uid == $uid' <<<"$ANSWER"
}
has_the_others_alone() { diff <(grep -v "^$1:" work/old-signers) "$TABLE"; }
goes_by_the_agent() {
  puts_the_old_table_back && ask host.user.delete '{"name": "site-d"}' \
    && jq -e '.ok and .data.removed' <<<"$ANSWER" && ! getent passwd site-d \
    && has_the_others_alone "$1"
}
next_is_unsigned() {
  mail_from site-d box@beta.test <<<'From: web@alpha.test' || true
  delivered "$PROMPT" && is_unsigned
}
is_frozen() {
  systemctl freeze keel.service \
    && [ "$(systemctl show --value --property FreezerState keel.service)" = frozen ]
}
next_owner() {
  local uid=$1
  must D3 "the panel" "it is frozen, only the agent works" "it is not" is_frozen || return 0
  must D3 "an account made by the agent alone while the table is an old one" \
    "it gets the uid of the closed user" "it does not" gets_the_same_uid "$uid" || return 0
  verdict D3 "the table then" "without that uid, the other rows stay" "it is not" \
    has_the_others_alone "$uid"
  takes_effect D3 "its letters from alpha.test without a signature" next_is_unsigned
  verdict D4 "that account removed by the agent, with the old table there again" \
    "its uid is out of the table, the other rows stay" "it is not" goes_by_the_agent "$uid"
}
panel_is_back() { systemctl thaw keel.service && eventually 120 panel_answers; }
closed_user() {
  local id uid
  id=$(made hosting.user.create name=site-c "account=${ACCOUNTS[alpha.test]}") || true
  verdict D1 "another user of the account of alpha.test" "in the table within 2 minutes" "it is not" \
    eventually 120 in_the_table site-c alpha.test
  uid=$(id -u site-c) || return 0
  cp "$TABLE" work/old-signers
  verdict D2 "that user is closed" "its uid is out of the table when the account goes" "it stays" \
    leaves_before_its_account "$uid" site-c "$id"
  verdict D2 "the other rows of the table" "as before" "they are not" are_both_in_the_table
  next_owner "$uid"
  verdict D5 "the panel after that" "it answers" "it does not" panel_is_back
}

keys_and_table() { (cd "$KEYS" && sha256sum -- *.key && sort signers); }
is_all_back() { diff <(printf '%s\n' "$BEFORE_LOSS") <(keys_and_table); }
as_keel() { (cd /var/lib/keel && runuser -u keel -- "$KEEL" "$@") >>"$STAND_LOG" 2>&1; }
panel_answers() { ctl keel.component.list | jq -e 'has("data")'; }
moves_to_another_server() {
  BEFORE_LOSS=$(keys_and_table)
  as_keel backup --out "$ARCHIVE" || return 1
  systemctl stop keel.service
  rm -f "${KEYS:?}"/*
  cp -p "$SEAL" work/carried.key
  openssl rand -hex 32 >"$SEAL"
  as_keel restore "$ARCHIVE" || return 1
  cp -p work/carried.key "$SEAL" && rights "$SEAL" 'root:root 600' || return 1
  systemctl start keel.service
  eventually 120 panel_answers
}
restored() {
  must R1 "the panel restored without the keys, with the sealing key carried over before its start" \
    "it answers" "it does not" moves_to_another_server || return 0
  verdict R2 "the keys and the table" "the same as before, within 4 minutes" "they are not" \
    eventually 240 is_all_back
  takes_effect R3 "the keys after the restore" becomes_signed_by "$ALPHA"
  mail_by_site site-b beta.test box@alpha.test
  expect_signed R3 "the site of beta.test after the restore" beta.test "$BETA"
}

problem_names() {
  ctl notify.problem.list | jq -e --arg id "${DOMAINS[$1]}" \
    '[.data.data[] | select(.key == "hosting.mail.key.lost" and .clearedAt == null) | .subject] == [$id]'
}
has_another_selector() { [ "$(selector_of alpha.test)" != "$ALPHA" ]; }
sealed_by_another() {
  openssl rand -hex 32 >"$SEAL"
  rm -f "${KEYS:?}/alpha.test_$ALPHA.key"
  verdict N1 "a key that is gone, with a sealed copy from another server" \
    "the problem names the domain" "it does not" eventually 180 problem_names alpha.test
  verdict N1 "the selector of alpha.test" "a new one" "the same" has_another_selector
  verdict N2 "the new key" "in the table within 5 minutes" "it is not" \
    eventually 300 in_the_table site-a alpha.test
  ALPHA=$(selector_of alpha.test)
  takes_effect N2 "the new key" becomes_signed_by "$ALPHA"
  verdict N3 "the problem" "gone" "it stays" eventually 180 no_problem_is_left
}

is_gone_without_a_trace() {
  ! compgen -G "$KEYS/beta.test_*" && ! grep 'beta\.test' "$TABLE" \
    && [ -z "$(dig +short @127.0.0.1 TXT "$BETA._domainkey.beta.test")" ]
}
deletes_beta() {
  ctl hosting.mail.domain.delete "ids=[\"${DOMAINS[beta.test]}\"]" | jq -e '.data.deleted == 1'
}
has_a_selector() { selector_of "$1"; }
gets_another_selector() {
  local again
  DOMAINS[beta.test]=$(made hosting.mail.domain.create name=beta.test "account=${ACCOUNTS[beta.test]}") \
    || return 1
  eventually 120 has_a_selector beta.test && again=$(selector_of beta.test) && [ "$again" != "$BETA" ]
}
are_not_in_the_journal() {
  journalctl --no-pager -b -o cat >work/journal
  ! grep -F 'PRIVATE KEY' work/journal || return 1
  (cd /tmp && runuser -u postgres -- psql -qtAX -d keel \
    -c 'SELECT sealed FROM keel.hosting_mail_key') >work/sealed || return 1
  sed -i '/^$/d' work/sealed
  [ -s work/sealed ] && ! grep -qFf work/sealed work/journal "$STAND_LOG"
}
deleted_domain() {
  local reloads
  reloads=$(dovecot_reloads)
  must X1 "the mail domain beta.test" "deleted" "it is not" deletes_beta || return 0
  verdict X1 "its key, its record and its rows" "gone" "something stays" \
    eventually 60 is_gone_without_a_trace
  eventually 30 has_reloaded_since "$reloads" && sleep 1
  mail_from site-b box@alpha.test <<<'From: web@beta.test' || true
  expect_unsigned X2 "beta.test by its owner after that"
  verdict X2 "beta.test made again the same day" "it gets another selector within 2 minutes" \
    "it does not" gets_another_selector
  verdict X3 "the private keys and their sealed copies" "in no line of the journal" "they are there" \
    are_not_in_the_journal
}

scenario() {
  installed || return 0
  signs_by_itself || return 0
  spoiled_record
  closed_user
  restored
  sealed_by_another
  deleted_domain
}

host_name
scenario | tee -a out/results.txt
