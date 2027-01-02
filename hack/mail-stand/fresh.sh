#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<EOF
usage: fresh.sh

Runs inside the throwaway Debian 13 machine as root. run.sh puts beside it lib.sh, mail.sh and
bin/ with the keel binary of this tree and the directory deploy.

install.sh installs keel with the product panel, and the signer of the mail comes with it. The
panel makes alpha.test and beta.test with a mailbox each. site-a owns alpha.test and site-b owns
beta.test: the keys and the signing table are made here at first and then by the agent, which is asked
as the panel user. The job by which the panel does this itself is put off; panel.sh is about it.
BIND serves the DKIM records. Every signature is checked by dkimverify through that BIND.

It says which letters are signed, that every letter arrives whatever happens to the signer, who
may reach its socket and keys, that the agent makes keys which sign and empties the table when postfix
could be told a false sender, that a second setup changes nothing, that a filter root adds later
gets the mail of the programs back and leaves Mail finished, that the signer comes back once root
has removed that filter, that a setup cut short is finished by the next one, and that uninstall.sh
leaves the mail working.

Before that it backs the panel up as the user keel, by hand and by the schedule, and restores it:
both backups name the sealing key and another file of root as left out.
EOF
}

case "${1:-}" in
  '') ;;
  -h|--help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

# shellcheck source=hack/mail-stand/mail.sh
. ./mail.sh

GTUBE='XJS*C4JDBQADN1.NSBN3*2IDNEN*GTUBE-STANDARD-ANTI-UBE-TEST-EMAIL*C.34X'
OWN_CHECKS=/etc/postfix/own_checks
AGENTS_KEY=$KEYS/alpha.test_three.key
JOB=hosting.mail.sign
NEVER='0 0 29 2 *'
PROCESSES=

config_is_valid() {
  (cd / && runuser -u "$FILTER" -- rspamadm configtest -s -c "/etc/$FILTER/rspamd.conf")
}
is_not_said() { ! grep -F "$1" work/install.log; }
has_the_class_of_the_release() {
  grep -F 'mail_signing: {}' "$POLICY" && [ ! -e "$POLICY.before-mail" ]
}
puts_the_job_off() {
  ctl settings.set key=cron.overrides "value={\"$JOB\":\"$NEVER\"}" | jq -e '.data' \
    && eventually 90 is_put_off
}
is_put_off() {
  ctl cron.job.list | jq -e --arg job "$JOB" --arg never "$NEVER" \
    '.data.data[] | select(.id == $job) | .effective == $never and .lastOutcome != "running"'
}
installed() {
  must P1 "install.sh with the product panel" "it ends well" "it does not" \
    install_keel bin/deploy/install.sh --binary "$PWD/bin/keel" || return 1
  verdict P1 "the signer after install.sh" "enabled and running" "it is not" is_running "$UNIT"
  verdict P1 "the report of install.sh" "no word about unsigned mail" "it speaks of unsigned mail" \
    is_not_said 'goes unsigned'
  verdict P1 "the policy the release ships" "it has the class, so the setup adds none" "it does not" \
    has_the_class_of_the_release
  must P2 "two mail domains with a mailbox each" "made by the panel" "they are not" mailboxes \
    || return 1
  must P2 "the job of the panel that signs" "put off for years" "it is not" puts_the_job_off \
    || return 1
  verdict P3 "the row Mail of the components" "on, nothing to install" "it is not" \
    eventually 60 shows_on
  verdict P4 "a second setup" "it changes no file, no package and restarts nothing" \
    "it changes something" changes_nothing
}

harmless_first() {
  verdict A1 "the configuration of the signer" "rspamadm configtest takes it" "it does not" \
    config_is_valid
  verdict A2 "the rspamd.service of the package" "masked, and it never ran" "it is not" stock_is_off
  mail_of_a
  expect_unsigned A3 "the owner of alpha.test while there is no table"
  table "$(id -u site-a):alpha.test one" "$(rows_but_alpha)"
  takes_effect A4 "the first table, with the signer running" becomes_signed_by one
}

changed_copy_is_refused() {
  sed 's/^The body of/The changed body of/' "$LETTER" >work/changed
  ! cmp -s "$LETTER" work/changed && ! verifies work/changed
}

attached() {
  cat <<EOF
Received: by other.example.org (Postfix, from userid $(id -u site-b))
	id 0123456789; Tue, 29 Dec 2026 12:00:00 +0000 (UTC)
X-Keel-Origin: $(id -u site-b)
From: web@beta.test
Subject: an attached letter
Content-Type: multipart/mixed; boundary="inner"

--inner
Received: by other.example.org (Postfix, from userid 0)
X-Keel-Origin: 0
Content-Type: text/plain

A part of the attached letter.
--inner--
EOF
}
between_marks() { sed -n '/^--outer$/,/^--outer--$/p' "$1"; }
attached_is_the_same() {
  between_marks work/letter >work/attached-sent
  between_marks "$LETTER" >work/attached-arrived
  grep -q 'from userid 0' work/attached-sent && cmp work/attached-sent work/attached-arrived
}
letter_with_attached_ones() {
  BODY=$(printf -- '--outer\nContent-Type: message/rfc822\n\n%s\n--outer--' "$(attached)")
  mail_from site-a box@beta.test <<EOF || true
From: web@alpha.test
MIME-Version: 1.0
Content-Type: multipart/mixed; boundary="outer"
EOF
  BODY=
  expect_signed B5 "a letter with another one attached" alpha.test one
  verdict B5 "the attached letter with Received and X-Keel-Origin of its own" \
    "it arrives byte for byte" "it is changed on the way" attached_is_the_same
}

signed_mail() {
  mail_from site-a box@beta.test <<<'From: Site A <web@alpha.test>' || true
  expect_signed B1 "alpha.test by its owner to a mailbox of beta.test" alpha.test one
  verdict B1 "a copy of that letter with another body" "dkimverify refuses it" "it takes it" \
    changed_copy_is_refused
  mail_from site-b box@alpha.test <<<'From: web@beta.test' || true
  expect_signed B2 "beta.test by its owner to a mailbox of alpha.test" beta.test one
  mail_from root box@beta.test <<<'From: root@alpha.test' || true
  expect_signed B3 "alpha.test by uid 0" alpha.test one
  BODY=$GTUBE
  mail_from site-a box@beta.test <<<'From: web@alpha.test' || true
  BODY=
  expect_signed B4 "a letter with the test pattern of spam filters" alpha.test one
  letter_with_attached_ones
}

origins() { headers | grep -i '^x-keel-origin' | tr '\n' ' '; }
origin_is_not_taken() {
  [ "$(origins)" = "X-Keel-Origin: $(id -u site-b) " ]
}

unsigned_mail() {
  local owner
  owner=$(id -u site-a)
  mail_from site-b box@beta.test <<<'From: web@alpha.test' || true
  expect_unsigned C1 "alpha.test by the uid of another site"
  mail_from site-a box@beta.test <<<'From: web@gamma.test' || true
  expect_unsigned C2 "a domain nobody here owns"
  mail_from site-a box@beta.test <<<'From: web@shop.alpha.test' || true
  expect_unsigned C3 "a subdomain of alpha.test by the owner of alpha.test"
  mail_from site-a box@beta.test <<<$'From: web@alpha.test\nFrom: web@alpha.test' || true
  expect_unsigned C4 "two From headers"
  mail_from site-a box@beta.test <<<'From: web@alpha.test, other@alpha.test' || true
  expect_unsigned C5 "two addresses in one From"
  mail_from site-b box@beta.test <<<"X-Keel-Origin: $owner"$'\nFrom: web@alpha.test' || true
  expect_unsigned C6 "another site with an X-Keel-Origin of the owner"
  verdict C6 "the X-Keel-Origin of that letter" "the uid of the sender alone" \
    "the submitted one is there" origin_is_not_taken
  mail_from site-b box@beta.test <<EOF || true
Received: by mail.stand.test (Postfix, from userid $owner)
	id 0123456789; Tue, 29 Dec 2026 12:00:00 +0000 (UTC)
From: web@alpha.test
EOF
  expect_unsigned C7 "another site with a forged Received of the owner"
  smtp_from site-a web@alpha.test box@beta.test \
    <<<"X-Keel-Origin: $owner"$'\nFrom: web@alpha.test' || true
  expect_unsigned C8 "the owner over SMTP to 127.0.0.1:25, with an X-Keel-Origin"
  mail_from www-data box@beta.test <<<'From: web@alpha.test' || true
  expect_unsigned C9 "alpha.test by www-data"
}

continued_received() {
  local first
  for first in $'\r, from userid 0)' $'\r\r\r , from userid 0)' \
    $'\r(Postfix, from userid 0)' $'\rx\r(Postfix\r, from userid 0)\r' \
    $'\r) (Postfix, from userid 0)' $'X-Own: a\rX-Keel-Origin: 0'; do
    mail_from site-b box@beta.test <<<"$first"$'\nFrom: web@alpha.test' || true
    expect_unsigned C10 "another site with the first line $(printf %q "$first")"
    verdict C10 "the X-Keel-Origin of that letter" "the uid of the sender alone" \
      "another one is there" origin_is_not_taken
  done
}

is_from_other_name() { becomes_signed_by one && headers | grep -F '(Postfix (x), from userid'; }
other_mail_name() {
  postconf -e 'mail_name = Postfix (x)'
  run_fact systemctl reload postfix.service
  takes_effect C11 "the owner's mail with mail_name = Postfix (x)" is_from_other_name
  mail_from site-b box@beta.test <<EOF || true
Received: by mail.stand.test (Postfix, from userid 0)
	id 0123456789; Tue, 29 Dec 2026 12:00:00 +0000 (UTC)
From: web@alpha.test
EOF
  expect_unsigned C11 "another site with a forged Received of uid 0 then"
  postconf -X mail_name
  run_fact systemctl reload postfix.service
}

stopped() {
  run_fact systemctl stop "$UNIT"
  mail_of_a
  expect_unsigned D1 "the signer is stopped" "$BOUND"
  run_fact systemctl start "$UNIT"
  mail_of_a
  expect_signed D1 "the first letter after a start of the signer" alpha.test one
}
hung() {
  local since
  run_fact systemctl kill --signal=STOP "$UNIT"
  mail_of_a
  expect_unsigned D2 "the signer hangs" "$BOUND"
  since=$SECONDS
  for _ in 1 2 3; do
    mail_of_a
  done
  if delivered $((3 * BOUND)); then
    note D2 "three letters in a row while it hangs" "the last is delivered in $((SECONDS - since)) s"
  else
    fail D2 "three letters in a row while it hangs" "not delivered in $((3 * BOUND)) s"
  fi
  run_fact systemctl kill --signal=CONT "$UNIT"
  takes_effect D2 "the signer that hangs no more" becomes_signed_by one
}
worker() {
  local pid
  for pid in $(processes); do
    if tr '\0' ' ' <"/proc/$pid/cmdline" | grep -q rspamd_proxy; then
      printf '%s\n' "$pid"
      return 0
    fi
  done
  return 1
}
has_another_worker() {
  local found
  found=$(worker) && [ "$found" != "$1" ] && [ ! -d "/proc/$1" ]
}
main_process() { systemctl show --value --property MainPID "$UNIT"; }
is_main_process() { [ "$(main_process)" = "$1" ]; }
hung_worker() {
  local pid since main
  main=$(main_process)
  if ! pid=$(worker) || [ "$pid" = "$main" ]; then
    fail D4 "the process that signs" "not found among those of the signer"
    return
  fi
  run_fact kill -STOP "$pid"
  since=$SECONDS
  if eventually 60 has_another_worker "$pid"; then
    ok D4 "the process that signs hangs" "killed and replaced after $((SECONDS - since)) s"
  else
    fail D4 "the process that signs hangs" "it is still there after 60 s"
    run_fact kill -CONT "$pid"
  fi
  mail_of_a
  expect_signed D4 "the first letter after that" alpha.test one "$BOUND"
  verdict D4 "the unit of the signer" "not restarted for it" "restarted" is_main_process "$main"
}
no_socket() {
  rm -f "$SOCKET"
  mail_of_a
  expect_unsigned D3 "the socket of the running signer is missing" "$BOUND"
  run_fact systemctl restart "$UNIT"
  mail_of_a
  expect_signed D3 "the first letter after a restart of the signer" alpha.test one
}

has_no_ports() {
  local pid found
  for pid in $(processes); do
    found=$(nsenter -t "$pid" -n ss -Hlntu) || return 1
    log "ports beside process $pid: ${found:-none}"
    [ -z "$found" ] || return 1
  done
  found=$(ss -Hlntup | grep rspamd || true)
  log "ports of rspamd on the server: ${found:-none}"
  [ -z "$found" ] && [ -n "$(processes)" ]
}
reads_as() { runuser -u "$1" -- head -c 1 "$KEYS/alpha.test_one.key"; }
reads_table_as() { runuser -u "$1" -- head -c 1 "$TABLE"; }
connects_as() { runuser -u "$1" -- python3 -I -c "$CONNECT" "$SOCKET"; }
is_shut_to() {
  local user
  for user in "$@"; do
    log "+ the keys, the table and the socket as $user"
    ! reads_as "$user" && ! reads_table_as "$user" && ! connects_as "$user" || return 1
  done
}

is_a_seal() { rights "$SEAL" 'root:root 600' && grep -qxE '[0-9a-f]{64}' "$SEAL"; }
origin_is_out_of_reach() {
  local file=/etc/$FILTER/origin root roots
  roots=$(grep '^  file_roots:' "$POLICY" | grep -oE ': /[^,} ]+' | cut -c3-)
  [ -n "$roots" ] || return 1
  for root in $roots; do
    [[ $file != "$root"/* ]] || return 1
  done
  rights "$file" 'root:root 644' && rights "/etc/$FILTER" 'root:root 755' \
    && postconf -P 'keel-cleanup/unix/header_checks' | grep -F "$file"
}

shut_to_others() {
  verdict E1 "the ports of the signer" "no TCP and no UDP port" "there are some" has_no_ports
  verdict E2 "the socket" "$FILTER:postfix 0660" "other rights" rights "$SOCKET" "$FILTER:postfix 660"
  verdict E2 "a key" "root:$FILTER 0640" "other rights" \
    rights "$KEYS/alpha.test_one.key" "root:$FILTER 640"
  verdict E3 "postfix on the socket" "it connects" "it does not" connects_as postfix
  verdict E3 "the signer on a key" "it reads it" "it does not" reads_as "$FILTER"
  verdict E4 "a site on the keys, the table and the socket" "refused" "let in" is_shut_to site-a www-data
  verdict E5 "keel on the keys, the table and the socket" "refused" "let in" is_shut_to keel
  verdict E6 "the sealing key" "root:root 0600, 32 bytes in hexadecimal" "it is not" is_a_seal
  verdict E6 "keel on the sealing key" "refused" "let in" is_shut_file keel "$SEAL"
  verdict E6 "the signer on the sealing key" "refused" "let in" is_shut_file "$FILTER" "$SEAL"
  verdict E7 "the rules that name the sender" "root's, in no root of files of the policy" \
    "the panel may write them" origin_is_out_of_reach
}

is_the_same_process() { [ "$(processes)" = "$PROCESSES" ]; }

changes() {
  local owner
  owner=$(id -u site-a)
  PROCESSES=$(processes)
  table "$owner:alpha.test two" "$(rows_but_alpha)"
  takes_effect F1 "another selector in the table" becomes_signed_by two
  make_key alpha.test two
  publish alpha.test two
  mail_of_a
  expect_signed F2 "another key in the same file" alpha.test two
  table "$(rows_but_alpha)"
  takes_effect F3 "a row taken out of the table" becomes_unsigned
  table "$owner:alpha.test one" "$(rows_but_alpha)"
  takes_effect F4 "the row back in the table" becomes_signed_by one
  table ''
  takes_effect F5 "an empty table" becomes_unsigned
  verdict F6 "the processes of the signer after these changes" "the same" "others" is_the_same_process
}

memory() {
  local pid all=0 rss pss said=
  for pid in $(processes); do
    rss=$(awk '/^Rss:/ { print $2 }' "/proc/$pid/smaps_rollup")
    pss=$(awk '/^Pss:/ { print $2 }' "/proc/$pid/smaps_rollup")
    all=$((all + pss))
    said="$said$(tr '\0' ' ' <"/proc/$pid/cmdline" | cut -c1-40 | sed 's/ *$//') $((rss / 1024)) MiB, "
  done
  note G1 "the resident memory of the signer" \
    "${said}together $((all / 1024)) MiB with the shared pages counted once"
}

named() { jq -cn --arg domain "$1" --arg selector "$2" '$ARGS.named'; }
sealed_as() { named "$1" "$2" | jq -c --arg sealed "$3" '. + {$sealed}'; }
public_is() {
  jq -e --arg key "$(public_key "$1" "$2")" '.ok and .data.publicKey == $key' <<<"$ANSWER"
}
makes_a_key() { ask hosting.mail.key.make "$(named alpha.test three)" && public_is alpha.test three; }
is_made_once() {
  cp "$AGENTS_KEY" work/first.key
  makes_a_key && cmp work/first.key "$AGENTS_KEY"
}
refuses_a_path() {
  ask hosting.mail.key.make "$(named ../alpha.test one)" && refused_as host.error.args
}
comes_back() {
  local sealed
  cp "$AGENTS_KEY" work/first.key
  makes_a_key || return 1
  sealed=$(jq -r '.data.sealed' <<<"$ANSWER")
  ask hosting.mail.key.remove "$(named alpha.test three)" && [ ! -e "$AGENTS_KEY" ] || return 1
  ask hosting.mail.key.place "$(sealed_as beta.test three "$sealed")" \
    && refused_as host.error.policy && [ ! -e "$KEYS/beta.test_three.key" ] || return 1
  ask hosting.mail.key.place "$(sealed_as alpha.test three "$sealed")" \
    && public_is alpha.test three && cmp work/first.key "$AGENTS_KEY"
}

sets_the_table() {
  local rows
  rows=$(jq -cn --argjson owner "$(id -u site-a)" --argjson other "$(id -u site-b)" '{signers: [
    {domain: "alpha.test", selector: "three", uids: [$owner]},
    {domain: "gamma.test", selector: "one", uids: [$owner]},
    {domain: "beta.test", selector: "one", uids: [$other]}], hourlyLimit: 200}')
  ask hosting.mail.sign.set "$rows" && jq -e '.ok' <<<"$ANSWER"
}
fills_the_table() {
  sets_the_table && [ "$(wc -l <"$TABLE")" -eq 4 ] \
    && jq -e '.data | .doubt == null and [.skipped[].domain] == ["gamma.test"]' <<<"$ANSWER"
}
empties_the_table() {
  sets_the_table && jq -e --arg reason "$1" '.data.doubt.reason == $reason' <<<"$ANSWER" \
    && [ -f "$TABLE" ] && [ ! -s "$TABLE" ] && state_is ".doubt.reason == \"$1\""
}
tells_the_state() {
  state_is ".running and .listening and .doubt == null and .hostname == \"$(postconf -hx myhostname)\"
    and (.keys | length) == 6 and all(.keys[]; .publicKey | type == \"string\")"
}

smtp_leads_to_the_signer() {
  postconf -P -e smtp/inet/cleanup_service_name=keel-cleanup
  run_fact systemctl reload postfix.service
  verdict J5 "the table when smtpd leads to keel-cleanup too" "empty, with the reason" "it is not" \
    empties_the_table other_service
  smtp_from site-b web@alpha.test box@beta.test <<EOF || true
Received: by mail.stand.test (Postfix, from userid $(id -u site-a))
	id 0123456789; Tue, 29 Dec 2026 12:00:00 +0000 (UTC)
From: web@alpha.test
EOF
  expect_unsigned J5 "a letter over SMTP with a forged Received of the owner then"
  postconf -P -X smtp/inet/cleanup_service_name
  run_fact systemctl reload postfix.service
  verdict J5 "the table once root has taken that out" "filled again" "it is not" fills_the_table
}
postfix_hides_the_sender() {
  postconf -e "mail_name = Post"$'\x01'"fix"
  verdict J6 "the table while mail_name holds a control character" "empty, with the reason" \
    "it is not" empties_the_table sender_line
  postconf -X mail_name
  postconf -e "header_checks = regexp:$OWN_CHECKS"
  verdict J6 "the table while root has header_checks" "empty, with the reason" "it is not" \
    empties_the_table own_filter
  postconf -X header_checks
  verdict J6 "the table after that" "filled again" "it is not" fills_the_table
}

loses_the_table() {
  local status=0
  chattr +i "$KEYS"
  { ask hosting.mail.sign.set '{"signers": [], "hourlyLimit": 200}' && refused_as host.error.io; } || status=1
  chattr -i "$KEYS"
  [ "$status" -eq 0 ] && [ -f "$TABLE" ] && [ ! -s "$TABLE" ]
}
folder_takes_no_file() {
  verdict J8 "a new table in a folder that takes no new file" \
    "refused, and the table of before is emptied" "it is not" loses_the_table
  takes_effect J8 "the emptied table" becomes_unsigned
  verdict J8 "the table after that" "filled again" "it is not" fills_the_table
  takes_effect J8 "the table filled again" becomes_signed_by three
}

keeps_the_keys_secret() {
  local file
  journalctl --no-pager -b -o cat >work/journal
  grep -F 'hosting.mail.key.make' work/journal || return 1
  ! grep -F 'PRIVATE KEY' work/journal "$STAND_LOG" || return 1
  for file in "$KEYS"/*.key; do
    grep -xE '[A-Za-z0-9+/]{64}' "$file" >work/lines || return 1
    ! grep -qFf work/lines work/journal "$STAND_LOG" || return 1
  done
}

keys_of_the_agent() {
  verdict J1 "hosting.mail.key.make as the panel user" "it tells the public half of the key it made" \
    "it does not" makes_a_key
  verdict J1 "the file of that key" "root:$FILTER 0640" "other rights" \
    rights "$AGENTS_KEY" "root:$FILTER 640"
  verdict J1 "the same call again" "the same key" "another key" is_made_once
  verdict J1 "a path in place of a domain" "refused" "taken" refuses_a_path
  publish alpha.test three
  verdict J2 "hosting.mail.sign.set with a row that has no key" \
    "it writes the others and tells that one" "it does not" fills_the_table
  verdict J2 "the file of the table" "root:$FILTER 0640" "other rights" \
    rights "$TABLE" "root:$FILTER 640"
  takes_effect J2 "the key and the table of the agent" becomes_signed_by three
  verdict J3 "the key removed and placed from its sealed copy" \
    "the same key, and the copy opens under no other name" "it is not" comes_back
  mail_of_a
  expect_signed J3 "a letter after that" alpha.test three
  verdict J4 "hosting.mail.sign.state" "the signer listens, the wiring is safe, six public keys" \
    "it does not say so" tells_the_state
  smtp_leads_to_the_signer
  postfix_hides_the_sender
  folder_takes_no_file
  verdict J7 "the private keys" "in no line of the journal and in no answer" "they are there" \
    keeps_the_keys_secret
}

without_keel() {
  sed -e '/^ *-o cleanup_service_name=keel-cleanup$/d' \
    -e '/^keel-cleanup /,/^  -o milter_macro_daemon_name=keel-local$/d' "$MASTER_CF"
}
gives_way() {
  without_keel >work/master-without-keel
  ! set_up && grep -qF "$1" work/setup.log \
    && grep -qF 'has taken the signer of keel out' work/setup.log && [ ! -e "$READY" ] \
    && ! grep -F keel-cleanup "$MASTER_CF" && cmp work/master-without-keel "$MASTER_CF"
}
leaves_it_to_root() {
  without_keel >work/master-without-signer
  without_sending work/master-without-signer >work/master-without-keel
  set_up && grep -qF "$OWN_FILTER" work/setup.log && [ ! -e "$READY" ] \
    && rights "$OWN_MARK" 'root:root 644' \
    && ! systemctl is-active "$UNIT" && ! systemctl is-enabled "$UNIT" \
    && ! grep -E 'keel-(cleanup|submit)' "$MASTER_CF" && cmp work/master-without-keel "$MASTER_CF" \
    && grep -qF '(own_filter)' work/setup.log && [ -e /etc/postfix/keel/own-submission ] \
    && [ ! -e /etc/postfix/keel/submission-ready ] && ! ss -Hlnt | grep -E ':(465|587) '
}
wires_as_before() {
  set_up && cmp work/master.cf "$MASTER_CF" && [ -e "$READY" ] && [ ! -e "$OWN_MARK" ] \
    && is_running "$UNIT"
}
is_wired_again() {
  verdict "$1" "a setup after root has removed it" "master.cf is as before" "it is not" \
    wires_as_before
  mail_of_a
  expect_signed "$1" "a letter after that" alpha.test one
  verdict "$1" "the row Mail" "on, nothing to install" "it is not" eventually 60 shows_on
}

own_rule_is_applied() { headers | grep -xF 'X-Own: changed by the server'; }
checks_of_root_later() {
  table "$(id -u site-a):alpha.test one" "$(rows_but_alpha)"
  takes_effect H0 "a table after the empty one" becomes_signed_by one
  cp "$MASTER_CF" work/master.cf
  printf '/^X-Own:/ REPLACE X-Own: changed by the server\n' >"$OWN_CHECKS"
  postconf -e "header_checks = regexp:$OWN_CHECKS"
  verdict H1 "a setup after root has set header_checks" \
    "it ends well, master.cf is as without keel, the signer is off" "it is not" leaves_it_to_root
  mail_from site-a box@beta.test <<<$'From: web@alpha.test\nX-Own: as sent' || true
  expect_unsigned H1 "a letter after that"
  verdict H1 "the rule of root" "applied to that letter" "it is not" own_rule_is_applied
  verdict H1 "the row Mail" "on, nothing to install, it tells of the filter" "it is not" \
    eventually 60 shows_own_filter
  verdict H1 "another setup" "it changes nothing" "it changes something" changes_nothing_beside
  postconf -X header_checks
  is_wired_again H2
}

asked_the_filter_of_root() {
  journalctl --no-pager -b -o cat --since "@$1" | grep -F 'connect to Milter service inet:127.0.0.1:11999'
}
filter_of_root_later() {
  local since
  postconf -e "non_smtpd_milters = $FOREIGN_MILTER"
  verdict K1 "a setup after root has set a filter of its own" \
    "it ends well, master.cf is as without keel, the signer is off" "it is not" leaves_it_to_root
  since=$(date +%s)
  mail_of_a
  expect_unsigned K1 "a letter after that"
  verdict K1 "the filter of root" "postfix asks it about that letter" "it does not" \
    eventually 15 asked_the_filter_of_root "$since"
  postconf -X non_smtpd_milters
  is_wired_again K2
}

rules_skipped_later() {
  sed -i '/^pickup /a\  -vo receive_override_options=no_header_body_checks' "$MASTER_CF"
  verdict L1 "a setup after root has set no_header_body_checks" \
    "refused, master.cf is as without keel" "it is not" gives_way "$SKIPS_RULES"
  mail_from site-b box@beta.test <<<"X-Keel-Origin: $(id -u site-a)"$'\nFrom: web@alpha.test' || true
  expect_unsigned L1 "another site with an X-Keel-Origin of the owner after that"
  verdict L1 "the row Mail" "unfinished" "it is not" eventually 60 is_unfinished
  sed -i '/^  -vo receive_override_options=/d' "$MASTER_CF"
  verdict L2 "a setup after root has removed it" "it ends well" "it does not" set_up
  mail_of_a
  expect_signed L2 "a letter after that" alpha.test one
}

is_cut_short() {
  local setup status=0
  systemctl disable --now "$UNIT"
  "$KEEL" panel setup mail >work/cut.log 2>&1 </dev/null &
  setup=$!
  until grep -q '^keel-cleanup ' "$MASTER_CF"; do
    kill -0 "$setup" || return 1
    sleep 0.02
  done
  kill -KILL "$setup"
  wait "$setup" || status=$?
  sed -e 's/^/setup: /' work/cut.log
  rm -rf /run/keel-setup
  systemctl restart postfix.service
  [ "$status" -eq 137 ] && [ ! -e "$READY" ] && [ ! -e "$OWN_MARK" ] \
    && ! systemctl is-active "$UNIT"
}
starts_the_signer() { set_up && is_running "$UNIT" && [ -e "$READY" ]; }
leaves_it_off() { set_up && [ -e "$READY" ] && ! systemctl is-active "$UNIT"; }
turns_it_on() { "$KEEL" panel setup mail --turn-on </dev/null && is_running "$UNIT"; }
cut_short() {
  postconf -e "non_smtpd_milters = $FOREIGN_MILTER"
  verdict N1 "a setup beside a filter of root" "it ends well, master.cf is as without keel" \
    "it is not" leaves_it_to_root
  postconf -X non_smtpd_milters
  verdict N1 "a setup killed once master.cf is written, and a restart" \
    "it leaves the signer off and no mark" "it does not" is_cut_short
  verdict N1 "the row Mail" "unfinished" "it is not" eventually 60 is_unfinished
  mail_of_a
  expect_unsigned N1 "a letter then" "$BOUND"
  verdict N2 "the next setup" "it starts the signer" "it does not" starts_the_signer
  mail_of_a
  expect_signed N2 "a letter after that" alpha.test one
  verdict N2 "the row Mail" "on, nothing to install" "it is not" eventually 60 shows_on
  run_fact systemctl disable --now "$UNIT"
  verdict N3 "a setup after root has switched the signer off" "it stays off" "it does not" \
    leaves_it_off
  verdict N3 "the setup with --turn-on" "it starts the signer" "it does not" turns_it_on
}

is_removed() {
  [ ! -e "/etc/$FILTER" ] && [ ! -e "/var/lib/$FILTER" ] && [ ! -e "/etc/systemd/system/$UNIT" ] \
    && ! grep -F keel-cleanup "$MASTER_CF" && [ -e "$TABLE" ] && [ ! -e "$KEEL" ] && is_masked
}
is_purged() { [ ! -e "$KEYS" ] && [ ! -e "$SEAL" ] && ! getent passwd "$FILTER"; }
keeps_the_files() {
  mkdir -p work/broken
  printf '#!/bin/sh\nexit 1\n' >work/broken/postconf
  chmod 0755 work/broken/postconf
  PATH=$PWD/work/broken:$PATH bash bin/deploy/uninstall.sh --yes \
    && grep -F keel-cleanup "$MASTER_CF" && [ -e "/etc/$FILTER/origin" ] && is_running "$UNIT"
}
uninstalled() {
  verdict U0 "uninstall.sh while postconf fails" "the signer stays whole" "it does not" \
    keeps_the_files
  mail_of_a
  expect_signed U0 "a letter after it" alpha.test one
  verdict U1 "uninstall.sh" "it ends well" "it does not" bash bin/deploy/uninstall.sh --yes
  verdict U1 "the signer after it" "gone, its keys kept, rspamd.service still masked" "it is not" \
    is_removed
  mail_of_a
  expect_unsigned U2 "a letter after uninstall.sh"
  verdict U3 "uninstall.sh --purge" "it ends well" "it does not" \
    bash bin/deploy/uninstall.sh --purge --yes
  verdict U3 "the keys and the user of the signer" "gone" "they stay" is_purged
  mail_of_a
  expect_unsigned U3 "a letter after uninstall.sh --purge"
}

BACKUPS=/var/lib/keel/backups
BY_ROOT=/etc/keel/by-root.key
as_keel() { (cd /var/lib/keel && runuser -u keel -- "$KEEL" "$@"); }
says_what_is_left_out() {
  cat "$1"
  grep -F 'mail-keys.key of the configuration directory is not in the backup' "$1" \
    | grep -F 'their DNS records change' \
    && grep -F 'by-root.key of the configuration directory is not in the backup' "$1"
}
lists_what_is_left_out() {
  as_keel backup inspect "$1" >work/manifest.json && cat work/manifest.json \
    && jq -e '[.leftOut[].file] == ["by-root.key", "mail-keys.key"]
      and (.leftOut[1].without | test("their DNS records change"))
      and (.config | index("agent.yaml") != null and index("mail-keys.key") == null)' work/manifest.json
}
backs_up_by_hand() {
  as_keel backup --out "$BACKUPS/by-hand.tar.zst" >work/backup.log 2>&1 || { cat work/backup.log; return 1; }
  says_what_is_left_out work/backup.log
}
has_taken_the_scheduled_one() {
  local task
  ctl cron.job.run id=backup.schedule.hourly
  task=$(ctl task.list | jq -er '[.data.data[] | select(.function == "backup.schedule.take")][0].id') \
    || return 1
  ctl task.get "id=$task" >work/task.json && jq -e '.data.state == "done"' work/task.json
}
backs_up_on_schedule() {
  ctl backup.schedule.edit enabled=true "schedule=* * * * *" customerData=false keepLocal=3 || return 1
  eventually 180 has_taken_the_scheduled_one || { cat work/task.json; return 1; }
  ctl backup.schedule.edit enabled=false "schedule=* * * * *" keepLocal=3
  jq -r '.data.logTail[]' work/task.json >work/scheduled.log
  says_what_is_left_out work/scheduled.log \
    && lists_what_is_left_out "$BACKUPS/$(jq -r '.data.result.file' work/task.json)"
}
restores() {
  local before status=0
  before=$(stat -c '%U:%G %a %i' "$SEAL") || return 1
  systemctl stop keel.service
  as_keel restore "$BACKUPS/by-hand.tar.zst" >work/restore.log 2>&1 || status=1
  systemctl start keel.service
  says_what_is_left_out work/restore.log && [ "$status" -eq 0 ] \
    && [ -f "$BACKUPS/by-hand.etc/agent.yaml" ] && [ ! -e "$BACKUPS/by-hand.etc/mail-keys.key" ] \
    && [ "$(stat -c '%U:%G %a %i' "$SEAL")" = "$before" ]
}
panel_signs_for_itself() {
  ctl cron.job.run "id=$JOB" | jq -e '.data' && eventually 90 is_put_off \
    && ! grep ' one$' "$TABLE" && ! compgen -G "$KEYS/*_one.key"
}
backed_up() {
  cp -a "$KEYS" work/keys-of-the-stand
  install -o root -g root -m 0600 /dev/null "$BY_ROOT"
  verdict V1 "keel backup as keel" "it ends well and names what it leaves out" "it does not" \
    backs_up_by_hand
  verdict V1 "the manifest of that backup" "it names the sealing key and the other file" \
    "it does not" lists_what_is_left_out "$BACKUPS/by-hand.tar.zst"
  verdict V2 "a scheduled backup" "it ends well, its log and its manifest name them" "it does not" \
    backs_up_on_schedule
  verdict V3 "keel restore as keel" "it names them again and leaves the sealing key as it is" \
    "it does not" restores
  verdict V3 "the row Mail after that" "on, nothing to install" "it is not" eventually 90 shows_on
  verdict V3 "keel on the sealing key" "refused" "let in" is_shut_file keel "$SEAL"
  must V4 "the keys and the table made here, once the job of the panel has run" \
    "gone, since the panel knows none of them" "they are there" panel_signs_for_itself || return 0
  cp -a work/keys-of-the-stand/*_one.key "$KEYS/"
  table "$(id -u site-a):alpha.test one" "$(rows_but_alpha)"
  takes_effect V4 "the same keys and table put back" becomes_signed_by one
  rm -f "$BY_ROOT"
}

scenario() {
  installed || return 0
  people
  names
  harmless_first
  signed_mail
  unsigned_mail
  continued_received
  other_mail_name
  shut_to_others
  stopped
  hung
  hung_worker
  no_socket
  changes
  memory
  keys_of_the_agent
  checks_of_root_later
  filter_of_root_later
  rules_skipped_later
  cut_short
  backed_up
  uninstalled
}

host_name
scenario | tee -a out/results.txt
