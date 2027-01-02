#!/usr/bin/env bash
cd "$(dirname "$0")" || exit 1

usage() {
  cat <<EOT
usage: webmail.sh [--after-reboot]

Runs inside the throwaway Debian 13 machine as root. run.sh puts beside it lib.sh, mail.sh,
sending-lib.sh, webmail-lib.sh, client.py, stub.py and bin/ with the keel binary of this tree and the
directory deploy. It runs the script twice, with a reboot of the machine in between.

install.sh installs keel with the product panel. Two accounts get two mailboxes each, and box@beta.test is
read through /webmail of the panel as a browser does. Between the two runs run.sh opens it in browsers.

It says that the page comes with its own policy and its program, that a mailbox signs in and reads its
letters over HTTP/1.1 and HTTP/2, that a letter of 1 MiB is cleaned and one that unfolds is shown as text,
that the cookie of the panel and what a browser says about its address stay away from the client, that
wrong passwords are counted by the address the panel sees, that whoever else listens in place of the client,
root or the kernel behind a link, is told nothing, that a stream lives longer than a minute and
tells of a letter at once, and that the process has no network and reads nothing of keel.

It also says that a letter written at the page arrives, once for its number, with a copy in Sent, and a file
of 35 000 000 bytes with it unchanged, that the client alone reaches the socket it sends over and not the
directory of postfix behind it, that nobody sends from there as somebody else, without a password or from a
suspended account, and that the page sends on after a restart of postfix and after a reboot. While the client is
stopped the panel answers 503 for it alone, and once it is turned off dovecot goes on without its file.
A letter is not indexed for a search by its text before the first such search, which finds a word by its
beginning, е and ё alike and no part in the middle, and the index goes with the mailbox.
After the reboot the sockets are there and dovecot runs, and uninstall.sh leaves nothing of the client.
EOT
}

AFTER_REBOOT=
case "${1:-}" in
  '') ;;
  --after-reboot) AFTER_REBOOT=1 ;;
  -h|--help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

# shellcheck source=hack/mail-stand/mail.sh
. ./mail.sh
# shellcheck source=hack/mail-stand/sending-lib.sh
. ./sending-lib.sh
# shellcheck source=hack/mail-stand/webmail-lib.sh
. ./webmail-lib.sh

READER=box@beta.test
SOUGHT=seek@beta.test
ATTACHED='import email, sys
from pathlib import Path
letter = email.message_from_bytes(Path(sys.argv[1]).read_bytes())
files = [part for part in letter.walk() if part.get_filename() == "sheet.bin"]
Path(sys.argv[2]).write_bytes(files[0].get_payload(decode=True))'
LISTENER=
SINCE=0
TELL='import socket, sys
line = socket.socket(socket.AF_UNIX)
line.settimeout(30)
line.connect(sys.argv[1])
line.sendall(sys.stdin.buffer.read())
line.shutdown(socket.SHUT_WR)
print(line.makefile().read())'

remembers() { (umask 077 && declare -p PASSWORDS | sed 's/^declare -A/declare -gA/' >work/passwords); }
installed() {
  must P1 "install.sh with the product panel" "it ends well" "it does not" \
    install_keel bin/deploy/install.sh --binary "$PWD/bin/keel" || return 1
  must P2 "two accounts with two mailboxes each" "made by the panel" "they are not" \
    boxes_with_aliases || return 1
  must P2 "their passwords" "kept for the checks after the reboot" "they are not" remembers || return 1
  must P3 "the certificate of the mail" "one file with its key" "it is not" knows_the_certificate \
    || return 1
  verdict P4 "the row Mail of the components" "on, nothing to install" "it is not" \
    eventually 60 shows_on
  must P4 "$CLIENT" "it runs and starts with the machine" "it does not" is_running "$CLIENT" || return 1
  verdict P5 "a second setup" "it changes no file, no package and restarts nothing" \
    "it changes something" changes_nothing
}

shown() {
  verdict W1 "/webmail" "it leads to /webmail/" "it does not" leads_to_the_page
  verdict W1 "/webmail/" "the page, with the policy of the client and that of the panel" "it is not" shows_the_page
  verdict W1 "the program of the page" "it is served" "it is not" starts_its_program
}

passes_as() {
  [ "$(at_the_panel "$1" -b "$JAR" -o /dev/null -w '%{http_code} %{http_version}' \
    "https://$PANEL/webmail/api/me")" = "200 $2" ]
}
only_the_letter_can_be_framed() {
  is_bound_by_the_panel text && ! grep -F "frame-ancestors 'none'" work/policy || return 1
  is_answered 200 me /api/me && is_bound_by_the_panel me && grep -F "frame-ancestors 'none'" work/policy
}
puts_a_letter() {
  {
    printf 'From: Boris <boris@example.org>\nSubject: %s\nMIME-Version: 1.0\n' "$1"
    printf 'Content-Type: text/html; charset=utf-8\n\n'
    cat
  } | doveadm save -u "$READER" -m INBOX
}
puts_a_letter_with_a_file() {
  printf '%s\n' 'From: Boris <boris@example.org>' "Subject: $1" 'MIME-Version: 1.0' \
    'Content-Type: multipart/mixed; boundary=part' '' \
    --part 'Content-Type: text/plain; charset=utf-8' '' 'The note is attached.' \
    --part 'Content-Type: text/plain' 'Content-Disposition: attachment; filename=note.txt' '' 'A note.' \
    --part-- | doveadm save -u "$READER" -m INBOX
}
a_long_report() {
  perl -e 'my $row = "<tr><td style=\"padding:4px;color:#102030\">A line of a long report</td>"
    . "<td align=\"right\"><a href=\"https://example.org/\">1 024,00</a></td></tr>\n";
    print "<table>", $row x (1024 * 1024 / (length($row) + 1) - 1), "</table>\n"'
}
is_cleaned_whole() {
  local rows since
  a_long_report >work/report.html
  rows=$(grep -c '<tr>' work/report.html)
  puts_a_letter report <work/report.html || return 1
  since=${EPOCHREALTIME/./}
  opens report || return 1
  echo "cleaned twice and read in $(((${EPOCHREALTIME/./} - since) / 1000)) ms"
  cat work/letter.body
  jq -e '.isReduced == false' work/letter.body \
    && [ "$(grep -o '<tr>' work/text.body | wc -l)" = "$rows" ]
}
is_shown_as_text() {
  local before
  before=$(client_process)
  perl -e 'print "<div>" x 200_000, "deep<img src=x onerror=alert(1)>\n"' | puts_a_letter unfolds
  opens unfolds && cat work/letter.body && jq -e '.isReduced == true' work/letter.body \
    && grep -F deep work/text.body && ! grep -F '<img' work/text.body \
    && [ "$(client_process)" = "$before" ] && is_signed_in
}
cleans_letters() { ! journalctl -q --no-pager -o cat -u "$CLIENT" | grep -F 'no letter can be cleaned'; }
memory_of_the_client() {
  awk '/^(RssAnon|VmHWM)/ { printf "%s %d KiB, ", $1, $2 }' "/proc/$(client_process)/status"
  printf 'the unit %d KiB, its peak %d KiB\n' \
    "$(($(systemctl show --value --property MemoryCurrent "$CLIENT") / 1024))" \
    "$(($(systemctl show --value --property MemoryPeak "$CLIENT") / 1024))"
}
read_in_the_browser() {
  must W2 "a mailbox at the page" "signed in" "it is not" signs_in_the_browser "$READER" || return 1
  note W2 "the memory of the client after that" "$(memory_of_the_client)"
  verdict W2 "its session over HTTP/1.1" "it is known" "it is not" passes_as --http1.1 1.1
  verdict W2 "its session over HTTP/2" "it is known" "it is not" passes_as --http2 2
  puts_a_letter hello <<<'<p>Good <b>news</b></p>' >>"$STAND_LOG" 2>&1
  puts_a_letter link <<<'<p>See <a href="https://example.org/offer">the offer</a></p>' \
    >>"$STAND_LOG" 2>&1
  puts_a_letter_with_a_file enclosure >>"$STAND_LOG" 2>&1
  verdict W3 "a letter of HTML" "in the list, and it opens" "it is not" opens hello
  verdict W3 "its text" "can be framed by the panel, and no other answer can" "it is not so" \
    only_the_letter_can_be_framed
  verdict W4 "the cleaner of letters" "it works from the binary of keel" "it does not" cleans_letters
  verdict W4 "a letter of 1 MiB" "cleaned, with every row" "it is not" is_cleaned_whole
  verdict W4 "a letter that unfolds without end" "shown as text, and the client goes on" \
    "it is not so" is_shown_as_text
  note W4 "the memory of the client after that" "$(memory_of_the_client)"
}

takes_the_socket_away() {
  systemctl stop "$CLIENT" || return 1
  systemctl stop stand-stub.service || true
  rm -f "$CLIENT_SOCKET"
}
puts_a_stub() {
  : >work/asked
  takes_the_socket_away && systemd-run --quiet --collect --unit=stand-stub \
    /usr/bin/python3 -I "$PWD/stub.py" "$CLIENT_SOCKET" "$PWD/work/asked" "$1" \
    && eventually 10 test -S "$CLIENT_SOCKET"
}
tells_root_nothing() {
  puts_a_stub root && is_away && [ ! -s work/asked ] \
    && journalctl -q --no-pager -o cat -u keel.service | grep -F 'uid 0 listens on the socket'
}
accounts() { ctl keel.account.list | jq -er '.data.data | length'; }
has_an_account_more() { [ "$(accounts)" = $(($1 + 1)) ]; }
writes_an_order() {
  echo '{"func":"keel.account.create","params":{"kind":"user"}}' >work/order
  { printf 'POST /webmail/x HTTP/1.1\r\nhost: %s\r\n\r\n' "$PANEL" && cat work/order; } >work/request
}
is_an_order() {
  local before
  writes_an_order && before=$(accounts) || return 1
  runuser -u keel -- python3 -I -c "$TELL" /run/keel/core.sock <work/request \
    && has_an_account_more "$before"
}
orders_nothing_through() {
  local before status
  before=$(accounts) && takes_the_socket_away \
    && runuser -u keel-webmail -- ln -s "$1" "$CLIENT_SOCKET" || return 1
  status=$(browse ordered /x --data-binary @work/order)
  echo "$status, with $before accounts before and $(accounts) after"
  [ "$status" = 503 ] && [ "$(accounts)" = "$before" ]
}
asks_twice() {
  local way
  for way in --http1.1 --http2; do
    at_the_panel --fail "$way" -H 'Authorization: Bearer stand-secret' \
      -H 'Cookie: __Host-Http-keel_session=stand-secret; __Host-keel_mail=own; other=stand-secret' \
      -H 'X-Real-IP: 198.51.100.1' -H 'X-Forwarded-For: 198.51.100.1' \
      -H 'X-Forwarded-Host: evil.example' -H 'Forwarded: for=198.51.100.1;host=evil.example' \
      "https://$PANEL/webmail/stub/a%2Fb?folder=a%2Fb" || return 1
  done
}
told_twice() { [ "$(tr -d '\r' <work/asked | grep -cxF "$1")" = 2 ]; }
keeps_to_the_panel() {
  asks_twice || return 1
  cat work/asked
  ! grep -iE 'stand-secret|198\.51\.100\.1|evil\.example|^(authorization|forwarded|x-forwarded-)' work/asked \
    && told_twice 'GET /webmail/stub/a%2Fb?folder=a%2Fb HTTP/1.1' && told_twice "host: $PANEL" \
    && told_twice 'x-real-ip: 127.0.0.1' && told_twice 'cookie: __Host-keel_mail=own'
}
gives_the_socket_back() {
  takes_the_socket_away && systemctl start "$CLIENT" && eventually 15 is_signed_in
}
guess() {
  local address=$1 number=$2
  at_the_panel --interface "$address" -H "X-Real-IP: 198.51.100.$number" \
    -H "X-Forwarded-For: 198.51.100.$number" -H "Forwarded: for=198.51.100.$number" \
    -H "Origin: https://$PANEL" -H 'X-Keel-Mail: 1' -H 'Content-Type: application/json' \
    --data "{\"login\":\"nobody$number@alpha.test\",\"password\":\"wrong\"}" \
    -o /dev/null -w '%{http_code}\n' "https://$PANEL/webmail/api/sign-in"
}
counts_by_the_true_address() {
  local number round guesses
  : >work/guesses
  for round in 0 10; do
    guesses=()
    for number in $(seq 10); do
      guess 127.0.0.9 "$((round + number))" >>work/guesses &
      guesses+=("$!")
    done
    wait "${guesses[@]}" || return 1
  done
  cat work/guesses
  [ "$(grep -cxF 401 work/guesses)" = 20 ] && [ "$(guess 127.0.0.9 21)" = 429 ] \
    && [ "$(guess 127.0.0.10 22)" = 401 ]
}
kept_apart() {
  must A1 "a stub of the user of the client on its socket" "it listens" "it does not" \
    puts_a_stub keel-webmail || return 1
  verdict A1 "a request with the cookie and a token of the panel and a false address" \
    "the client gets its own cookie, the true address and nothing of the rest" "it gets more" \
    keeps_to_the_panel
  verdict A2 "the same stub run by root" "503, and it is told nothing" "it is asked" \
    tells_root_nothing
  verdict A3 "a request with a command of the panel in it, given to the socket of the kernel by the user keel" \
    "the command is run, by the owner" "it is not" is_an_order
  verdict A3 "the same request to /webmail, with a link to that socket in place of the client" \
    "503, and nothing is run" "it is not so" orders_nothing_through /run/keel/core.sock
  verdict A3 "the same with a link to the socket of the agent" "503, and nothing is run" \
    "it is not so" orders_nothing_through /run/keel/agent.sock
  must A3 "the client after that" "it is back, and the session with it" "it is not" \
    gives_the_socket_back || return 1
  verdict A4 "20 wrong passwords of one address that names another each time" \
    "the next one has to wait, and that of another address does not" "it is not so" \
    counts_by_the_true_address
}

listens() {
  : >work/events
  at_the_panel -N --max-time 600 -b "$JAR" -o work/events "https://$PANEL/webmail/api/events" \
    2>>"$STAND_LOG" &
  LISTENER=$!
  SINCE=$SECONDS
  eventually 10 grep -q '^:' work/events
}
news() { grep -cF '"folder":"INBOX"' work/events || true; }
has_more_news() { [ "$(news)" -gt "$1" ]; }
hears_of_a_letter() {
  local before
  before=$(news)
  mail_of_a
  eventually 10 has_more_news "$before" || { cat work/events; return 1; }
  eventually 5 finds "$SUBJECT"
}
lives_on() {
  while [ $((SECONDS - SINCE)) -lt 75 ]; do sleep 1; done
  cat work/events
  kill -0 "$LISTENER" && [ "$(grep -c '^:' work/events)" -ge 3 ]
}
is_over() { ! kill -0 "$LISTENER" 2>/dev/null; }
followed() {
  must E1 "the events of the mailbox" "the stream begins at once" "it does not" listens || return 1
  sleep 2
  verdict E1 "a letter of a program of the server" "told within 10 s, and in the list" "it is not" \
    hears_of_a_letter
  verdict E2 "the same stream after 75 s" "open, with a sign of life every 25 s" "it is not" lives_on
  verdict E2 "a letter then" "told within 10 s, and in the list" "it is not" hears_of_a_letter
}

has_no_network() {
  local links
  links=$(nsenter --target "$(client_process)" --net ip -br link) || return 1
  echo "$links"
  [ "$(awk '{ print $1 }' <<<"$links")" = lo ]
}
is_shut_out() {
  local path
  as_the_client ls /etc/keel-webmail/config.yaml || return 1
  for path in /etc/keel /run/keel /var/lib/keel /run/postgresql "$MAIL" "$KEYS"; do
    [ -e "$path" ] || { echo "$path is not there"; return 1; }
    ! as_the_client ls "$path/" || return 1
  done
  ! as_the_client python3 -I -c "$CONNECT" /run/keel/agent.sock \
    && ! as_the_client python3 -I -c "$CONNECT" /run/keel/core.sock
}
is_open_to_the_panel_alone() {
  rights "$(dirname "$CLIENT_SOCKET")" 'keel-webmail:keel 2750' \
    && rights "$(dirname "$MAIL_SOCKET")" 'root:keel-webmail 750' \
    && ! runuser -u site-a -- python3 -I -c "$CONNECT" "$CLIENT_SOCKET" \
    && ! runuser -u site-a -- python3 -I -c "$CONNECT" "$MAIL_SOCKET" \
    && ! runuser -u keel -- python3 -I -c "$CONNECT" "$MAIL_SOCKET" \
    && runuser -u keel -- python3 -I -c "$CONNECT" "$CLIENT_SOCKET"
}
takes_letters_of_the_client_alone() {
  local user
  rights "$SUBMIT_SOCKET" 'keel-webmail:keel-webmail 600' || return 1
  for user in site-a keel vmail; do
    ! runuser -u "$user" -- python3 -I -c "$CONNECT" "$SUBMIT_SOCKET" || return 1
  done
  as_the_client python3 -I -c "$CONNECT" "$SUBMIT_SOCKET"
}
has_no_way_into_postfix() {
  local folder=/var/spool/postfix/private
  [ -S "$folder/keel-webmail" ] && ! as_the_client ls "$folder" \
    && ! as_the_client python3 -I -c "$CONNECT" "$folder/keel-webmail"
}
confined() {
  verdict C1 "the process of the client" "its network has nothing but a loopback of its own" "it has more" has_no_network
  verdict C1 "the files and sockets of keel and the mailboxes" "closed to the client" "they are not" \
    is_shut_out
  verdict C2 "the two sockets" "only keel reaches the first, and only the client the second" \
    "it is not so" is_open_to_the_panel_alone
  verdict C3 "the socket it sends over" "only the client reaches it" "it is not so" \
    takes_letters_of_the_client_alone
  verdict C3 "/var/spool/postfix/private" "closed to the client" "it is not" has_no_way_into_postfix
}

is_sent_once() { is_sent && came_once; }
carries_the_file() {
  head -c 35000000 /dev/urandom >work/sheet.bin
  uploads work/sheet.bin || return 1
  writes_at_the_page box@alpha.test "[\"$UPLOAD\"]" && is_sent && eventually 60 arrived || return 1
  python3 -I -c "$ATTACHED" "$LETTER" work/came.bin && cmp work/sheet.bin work/came.bin
}
takes_no_more_of_it() {
  from_the_page 410 gone "/api/m/$BOX/uploads/$UPLOAD?from=0" -H 'Content-Type: application/octet-stream' \
    --data-binary @work/piece
}
runs_postfix_as_itself() { pgrep -x smtpd && ! pgrep -u root -x smtpd; }
switch_account() {
  ctl "keel.account.$1" "id=${OWNERS[alpha.test]}" | jq -e '.data.changed'
}
has_senders() { [ "$(grep -c '@alpha.test ' "$SENDERS")" = "$1" ]; }
is_suspended() {
  switch_account suspend && eventually 30 has_senders 0 \
    && eventually 30 is_refused 553 unix box@alpha.test box@alpha.test desk@beta.test
}
is_resumed() {
  switch_account resume && eventually 30 has_senders 4 \
    && eventually 30 sends unix box@alpha.test box@alpha.test desk@beta.test
}
sends_after_a_restart_of_postfix() {
  local before
  before=$(client_process)
  systemctl restart postfix.service && is_sent_from_the_page box@alpha.test \
    && [ "$(client_process)" = "$before" ]
}
sent() {
  verdict S1 "a letter of the page to another domain" "sent, and it arrives" "it does not" \
    is_sent_from_the_page box@alpha.test
  verdict S1 "the same request again" "sent, and the letter is there once" "it is not so" \
    is_sent_once
  verdict S1 "its copy" "one in Sent" "it is not" has_a_copy
  verdict S2 "a letter with a file of 35 000 000 bytes, uploaded by pieces of 512 KiB" \
    "the file arrives byte for byte" "it does not" carries_the_file
  verdict S2 "the upload after that" "gone" "it is not" takes_no_more_of_it
  note S2 "the memory of the client after that" "$(memory_of_the_client)"
  rm -f work/sheet.bin work/came.bin
  expect_sent S3 "a mailbox over the socket of the client" unix box@alpha.test box@alpha.test desk@beta.test
  verdict S3 "the process of postfix behind it" "not one of root" "it is" runs_postfix_as_itself
  expect_sent S3 "its alias" unix box@alpha.test info@alpha.test desk@beta.test
  expect_refused S4 "the address of another mailbox" \
    553 unix box@alpha.test desk@alpha.test desk@beta.test
  expect_refused S4 "no address at all" 554 unix box@alpha.test '' desk@beta.test
  HEADERS='From: desk@alpha.test'
  expect_refused S4 "From of another mailbox" 554 unix box@alpha.test box@alpha.test desk@beta.test
  HEADERS=
  PASSWORD=wrong
  expect_refused S4 "a wrong password" 535 unix box@alpha.test box@alpha.test desk@beta.test
  PASSWORD=
  expect_refused S4 "no login" 554 unix - box@alpha.test desk@beta.test
  must S5 "the account of alpha.test suspended" "its addresses leave the map" "they stay" \
    is_suspended || return 0
  expect_refused S5 "its mailbox over the socket" 553 unix box@alpha.test box@alpha.test desk@beta.test
  must S5 "the account resumed" "its addresses are back" "they are not" is_resumed || return 0
  verdict S6 "a letter of the page after systemctl restart postfix" \
    "it arrives, and the client was not restarted" "it does not" sends_after_a_restart_of_postfix
}

stopped() {
  must D1 "systemctl stop $CLIENT" "it stops" "it does not" systemctl stop "$CLIENT" || return 1
  verdict D1 "the stream of the browser" "over" "it is not" eventually 5 is_over
  verdict D1 "/webmail then" "503, to be asked again in 5 s" "it is not" is_away
  verdict D1 "the panel" "it answers" "it does not" panel_answers
  verdict D1 "the mailbox over IMAP" "it is read" "it is not" reads_mail "$READER"
  works_from_mail_programs D1
  must D2 "systemctl start $CLIENT" "it starts" "it does not" systemctl start "$CLIENT" || return 1
  verdict D2 "the session of the browser" "it goes on" "it does not" eventually 15 is_signed_in
}

turns_the_client_off() {
  systemctl disable --now "$CLIENT" && set_up && [ ! -e "$CLIENT_DROP_IN" ] && has_the_penalty \
    && [ "$(systemctl is-enabled "$CLIENT")" = disabled ] && ! systemctl is-active "$CLIENT" \
    && has_no_way_out
}
turns_the_client_on() {
  systemctl enable "$CLIENT" && set_up && has_no_penalty && is_running "$CLIENT" && has_sending \
    && eventually 15 is_signed_in
}
turns_the_way_out_off() {
  systemctl disable --now "$WAY_OUT.socket" && set_up && only_reads && is_running "$CLIENT" \
    && [ ! -e "$SUBMIT_SOCKET" ] && [ "$(systemctl is-enabled "$WAY_OUT.socket")" = disabled ] \
    && ! systemctl is-active "$WAY_OUT.socket" && eventually 15 is_signed_in
}
turns_the_way_out_on() {
  systemctl enable "$WAY_OUT.socket" && set_up && has_sending && eventually 15 is_signed_in \
    && is_sent_from_the_page box@alpha.test
}
sending_turned_off() {
  must N1 "systemctl disable --now $WAY_OUT.socket and the setup after it" \
    "the client reads and has no way to send" "it is not so" turns_the_way_out_off || return 1
  verdict N1 "the row Mail then" "on, nothing to install" "it is not" eventually 90 shows_on
  verdict N1 "a second setup" "it changes no file, no package and restarts nothing" \
    "it changes something" changes_nothing
  verdict N1 "a letter of the page then" "409 with the code no_sending" "it is not" has_no_way_to_send
  works_from_mail_programs N1
  must N2 "systemctl enable $WAY_OUT.socket and the setup after it" \
    "a letter of the page is sent, and it arrives" "it does not" turns_the_way_out_on
}
has_no_way_to_send() { writes_at_the_page box@alpha.test && is_not_sent 409 no_sending; }
turned_off() {
  must O1 "systemctl disable --now $CLIENT and the setup after it" \
    "dovecot has its penalty back, and the client stays off, the socket it sent over too" "it is not so" turns_the_client_off \
    || return 1
  verdict O1 "the row Mail then" "on, nothing to install" "it is not" eventually 90 shows_on
  verdict O1 "a second setup" "it changes no file, no package and restarts nothing" \
    "it changes something" changes_nothing
  verdict O1 "/webmail then" "503" "it is not" is_away
  verdict O1 "the mailbox over IMAP" "it is read" "it is not" reads_mail "$READER"
  must O2 "systemctl enable $CLIENT and the setup after it" \
    "it runs, the session of the browser goes on, and the penalty is gone" "it is not so" \
    turns_the_client_on || return 1
  verdict O2 "the row Mail then" "on, nothing to install" "it is not" eventually 90 shows_on
}

domain_id() {
  ctl hosting.mail.domain.list | jq -er --arg name "$1" '.data.data[] | select(.name == $name) | .id'
}
makes_a_mailbox_to_search() { mailbox_of beta.test "$(domain_id beta.test)" seek sought; }
puts_a_russian_letter() {
  printf '%s\n' 'From: Boris <boris@example.org>' 'Subject: minutes' 'MIME-Version: 1.0' \
    'Content-Type: text/plain; charset=utf-8' 'Content-Transfer-Encoding: 8bit' '' \
    'Протокол собрания: ёлка поставлена.' | doveadm save -u "$SOUGHT" -m INBOX
}
home_of_the_sought() { doveadm user -f home "$SOUGHT"; }
indexed_letters_are() {
  local count
  count=$(
    set -o pipefail
    doveadm -f flow fts flatcurve stats -u "$SOUGHT" mailbox INBOX |
      awk 'match($0, /messages=[0-9]+/) { sum += substr($0, RSTART + 9, RLENGTH - 9) } END { print sum + 0 }'
  ) || return 1
  echo "letters in the index: $count"
  [ "$count" = "$1" ]
}
finds_by() {
  local said
  said=$(STAND_PASSWORD=${PASSWORDS[$SOUGHT]} python3 -I client.py search "$SOUGHT" "$1" "$2") \
    || return 1
  echo "$1 $2: $said"
  [ "$said" = "found $3" ]
}
finds_by_text() { finds_by TEXT "$@"; }
takes_the_index_with_it() {
  local home id
  home=$(home_of_the_sought) && [ -d "$home" ] || return 1
  id=$(ctl hosting.mail.mailbox.list \
    | jq -er --arg address "$SOUGHT" '.data.data[] | select(.address == $address) | .id') || return 1
  ctl hosting.mail.mailbox.delete "ids=[\"$id\"]" | jq -e '.data.deleted == 1' \
    && eventually 60 test ! -e "$home"
}
searched() {
  must T1 "a mailbox with a letter in Russian" "made" "it is not" makes_a_mailbox_to_search || return 1
  must T1 "the letter" "saved" "it is not" puts_a_russian_letter || return 1
  verdict T1 "a search by the subject" "the letter is found" "it is not" finds_by SUBJECT minutes 1
  verdict T1 "the mailbox after it" "its letters are not indexed" "they are" indexed_letters_are 0
  verdict T1 "a search over IMAP for a word of the text, in capitals" "the letter is found" "it is not" \
    finds_by_text ПРОТОКОЛ 1
  verdict T1 "the index of the text" "built by that search" "it is not there" indexed_letters_are 1
  verdict T2 "the beginning of a word" "found" "it is not" finds_by_text собра 1
  verdict T2 "a word with the other of the two letters е and ё" "found" "it is not" finds_by_text елка 1
  verdict T2 "a part in the middle of a word" "not found" "it is" finds_by_text обрани 0
  verdict T3 "the mailbox deleted" "its index goes with it" "it stays" takes_the_index_with_it
}

knows_the_passwords() {
  # shellcheck source=/dev/null
  . work/passwords && [ -n "${PASSWORDS[$READER]}" ]
}
has_the_sockets() { [ -S "$CLIENT_SOCKET" ] && [ -S "$MAIL_SOCKET" ] && has_a_way_out; }
nothing_is_left() {
  local path
  for path in "$CLIENT_DROP_IN" /etc/keel-webmail /etc/tmpfiles.d/keel-webmail.conf \
    "/etc/systemd/system/$CLIENT" "/etc/systemd/system/$WAY_OUT.socket" \
    "/etc/systemd/system/$WAY_OUT.service" /run/keel-webmail /run/keel-mail /var/lib/keel-webmail; do
    [ ! -e "$path" ] || { echo "$path is there"; return 1; }
  done
  ! getent passwd keel-webmail && ! systemctl is-active "$CLIENT" && ! grep -F keel- "$MASTER_CF" \
    && ! systemctl list-units --all --plain --no-legend "$WAY_OUT.*" | grep .
}
after_the_reboot() {
  mv out/logs/journal.log out/logs/journal-before.log
  must P2 "the passwords of the mailboxes" "known" "they are not" knows_the_passwords || return 0
  must R1 "the panel after the reboot" "it answers" "it does not" eventually 180 panel_answers \
    || return 0
  verdict R1 "dovecot and the client" "they run" "they do not" \
    systemctl is-active dovecot.service "$CLIENT"
  verdict R1 "the three sockets" "there" "they are not" eventually 15 has_the_sockets
  verdict R2 "the session of the browser" "it goes on" "it does not" eventually 30 is_signed_in
  verdict R2 "a mailbox at the page" "signed in" "it is not" signs_in_the_browser "$READER"
  NUMBER=1000
  verdict R2 "a letter of the page" "sent, and it arrives" "it does not" \
    is_sent_from_the_page box@alpha.test
  verdict R2 "the mailbox over IMAP" "it is let in" "it is not" is_let_in "$READER"
  verdict U1 "uninstall.sh --purge" "it ends well" "it does not" \
    bash bin/deploy/uninstall.sh --purge --yes
  verdict U1 "what the client had on the server" "gone" "it is not" nothing_is_left
  verdict U1 "the mailbox over IMAP after that" "it is let in" "it is not" is_let_in "$READER"
}

scenario() {
  people
  installed || return 0
  shown
  read_in_the_browser || return 0
  kept_apart || return 0
  confined
  sent
  followed || return 0
  stopped
  sending_turned_off || return 0
  turned_off
  searched
}

if [ -n "$AFTER_REBOOT" ]; then
  after_the_reboot | tee -a out/results.txt
  exit
fi
host_name
scenario | tee -a out/results.txt
