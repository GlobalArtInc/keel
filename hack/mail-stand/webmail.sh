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
tells of a letter at once, and that the process has no network and reads nothing of keel. While the client is
stopped the panel answers 503 for it alone, and once it is turned off dovecot goes on without its file.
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
  printf 'the unit %d KiB\n' "$(($(systemctl show --value --property MemoryCurrent "$CLIENT") / 1024))"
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

as_the_client() {
  nsenter --target "$(client_process)" --mount --net -- \
    setpriv --reuid keel-webmail --regid keel-webmail --clear-groups -- "$@"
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
confined() {
  verdict C1 "the process of the client" "its network has nothing but a loopback of its own" "it has more" has_no_network
  verdict C1 "the files and sockets of keel and the mailboxes" "closed to the client" "they are not" \
    is_shut_out
  verdict C2 "the two sockets" "only keel reaches the first, and only the client the second" \
    "it is not so" is_open_to_the_panel_alone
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
    && [ "$(systemctl is-enabled "$CLIENT")" = disabled ] && ! systemctl is-active "$CLIENT"
}
turns_the_client_on() {
  systemctl enable "$CLIENT" && set_up && has_no_penalty && is_running "$CLIENT" \
    && eventually 15 is_signed_in
}
turned_off() {
  must O1 "systemctl disable --now $CLIENT and the setup after it" \
    "dovecot has its penalty back, and the client stays off" "it is not so" turns_the_client_off \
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

knows_the_passwords() {
  # shellcheck source=/dev/null
  . work/passwords && [ -n "${PASSWORDS[$READER]}" ]
}
has_the_sockets() { [ -S "$CLIENT_SOCKET" ] && [ -S "$MAIL_SOCKET" ]; }
nothing_is_left() {
  local path
  for path in "$CLIENT_DROP_IN" /etc/keel-webmail /etc/tmpfiles.d/keel-webmail.conf \
    "/etc/systemd/system/$CLIENT" /run/keel-webmail /run/keel-mail /var/lib/keel-webmail; do
    [ ! -e "$path" ] || { echo "$path is there"; return 1; }
  done
  ! getent passwd keel-webmail && ! systemctl is-active "$CLIENT"
}
after_the_reboot() {
  mv out/logs/journal.log out/logs/journal-before.log
  must P2 "the passwords of the mailboxes" "known" "they are not" knows_the_passwords || return 0
  must R1 "the panel after the reboot" "it answers" "it does not" eventually 180 panel_answers \
    || return 0
  verdict R1 "dovecot and the client" "they run" "they do not" \
    systemctl is-active dovecot.service "$CLIENT"
  verdict R1 "the two sockets" "there" "they are not" eventually 15 has_the_sockets
  verdict R2 "the session of the browser" "it goes on" "it does not" eventually 30 is_signed_in
  verdict R2 "a mailbox at the page" "signed in" "it is not" signs_in_the_browser "$READER"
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
  followed || return 0
  stopped
  turned_off
}

if [ -n "$AFTER_REBOOT" ]; then
  after_the_reboot | tee -a out/results.txt
  exit
fi
host_name
scenario | tee -a out/results.txt
