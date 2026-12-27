# shellcheck shell=dash
STATE_DIR=/var/lib/keel-setup
TARGET_FILES=/usr/share/keel-setup/target
INSTALLER=$TARGET_FILES/usr/local/lib/keel-setup/install.sh
PRODUCTS='panel, dns, containers, kube'
KEY_LINE='^(ssh-ed25519|ssh-rsa|ecdsa-sha2-nistp(256|384|521)|sk-ssh-ed25519@openssh\.com|sk-ecdsa-sha2-nistp256@openssh\.com) +AAAA[A-Za-z0-9+/]+=*( .*)?$'
KEY_MAX_BYTES=65536
VERSION_FORM='^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$'
heads_named=0

log() {
  logger -t keel-setup "$@"
}

complain() {
  db_fset "$1" seen false
  db_input critical "$1" || true
  db_go || true
  db_fset "$2" seen false
}

channel_url() {
  sed -n 's/^DEFAULT_CHANNEL_URL=//p' "$INSTALLER"
}

head_version() {
  wget -q -T 15 -t 2 -O - "$(channel_url)$1/manifest.json" \
    | sed -n 's/^ *"payload": *"\([A-Za-z0-9+/=]*\)".*$/\1/p' \
    | base64 -d \
    | sed -n 's/^ *"version": *"\([0-9A-Za-z.-]*\)".*$/\1/p' \
    | head -n 1
}

name_the_heads() {
  if [ "$heads_named" -eq 1 ]; then
    return
  fi
  heads_named=1
  db_progress START 0 2 keel-setup/looking
  for head in stable:STABLE beta:BETA; do
    channel=${head%:*}
    version=$(head_version "$channel") || version=""
    if ! printf '%s\n' "$version" | grep -qE "$VERSION_FORM"; then
      log "the newest version of the channel $channel is not known"
      version="(the release channel did not answer)"
    fi
    db_subst keel-setup/version "${head#*:}" "$version"
    db_progress STEP 1
  done
  db_progress STOP
}

describe_access() {
  if [ -s "$STATE_DIR/authorized_keys" ]; then
    db_metaget keel-setup/access-key description
  else
    db_metaget keel-setup/access-none description
  fi
  db_subst keel-setup/ssh-password ACCESS "$RET"
}

accept_products() {
  db_get keel-setup/products
  products=$(printf '%s\n' "$RET" | tr -d ' ')
  if [ -z "$products" ] || printf '%s\n' "$products" | tr ',' '\n' | grep -qvxF "$(printf '%s\n' "$PRODUCTS" | tr -d ' ' | tr ',' '\n')"; then
    complain keel-setup/error-products keel-setup/products
    return 1
  fi
}

accept_version_choice() {
  db_get keel-setup/version
  case $RET in
    stable|beta|exact) ;;
    *)
      db_subst keel-setup/error-version VERSION "$RET"
      complain keel-setup/error-version keel-setup/version
      return 1
      ;;
  esac
}

accept_exact_version() {
  db_get keel-setup/exact-version
  version=$(printf '%s\n' "$RET" | tr -d ' ')
  if ! printf '%s\n' "$version" | grep -qE "$VERSION_FORM"; then
    db_subst keel-setup/error-version VERSION "$version"
    complain keel-setup/error-version keel-setup/exact-version
    return 1
  fi
  code=0
  wget -q -T 15 -t 2 -O /dev/null "$(channel_url)versions/$version/manifest.json" || code=$?
  case $code in
    0) ;;
    8)
      db_subst keel-setup/error-not-published VERSION "$version"
      complain keel-setup/error-not-published keel-setup/exact-version
      return 1
      ;;
    *) log "the release channel did not answer (wget $code); the version $version is checked on the first start" ;;
  esac
  db_set keel-setup/exact-version "$version"
}

refuse_key() {
  rm -f "$STATE_DIR/key" "$STATE_DIR/authorized_keys"
  db_subst keel-setup/error-key REASON "$1"
  complain keel-setup/error-key keel-setup/ssh-key
}

accept_key() {
  rm -f "$STATE_DIR/key" "$STATE_DIR/authorized_keys"
  db_get keel-setup/ssh-key
  given=$(printf '%s\n' "$RET" | sed 's/^ *//; s/ *$//')
  case $given in
    '')
      return 0
      ;;
    https://*)
      wget -q -T 20 -t 2 --max-redirect=0 -O - "$given" | head -c "$KEY_MAX_BYTES" | tr -d '\r' >"$STATE_DIR/key"
      if [ ! -s "$STATE_DIR/key" ]; then
        refuse_key "The address did not return a key. It must answer over https with a valid certificate, without a redirect."
        return 1
      fi
      ;;
    http://*)
      refuse_key "The address is not https, so the key could be replaced on the way."
      return 1
      ;;
    *)
      printf '%s\n' "$given" >"$STATE_DIR/key"
      ;;
  esac
  if grep -q 'PRIVATE KEY' "$STATE_DIR/key"; then
    refuse_key "What you gave is a private key. Give the public one, usually the file that ends in .pub."
    return 1
  fi
  grep -E "$KEY_LINE" "$STATE_DIR/key" >"$STATE_DIR/authorized_keys" || true
  rm -f "$STATE_DIR/key"
  if [ ! -s "$STATE_DIR/authorized_keys" ]; then
    refuse_key "What you gave holds no line that is a public SSH key."
    return 1
  fi
}

write_answers() {
  db_get keel-setup/products
  products=$(printf '%s\n' "$RET" | tr -d ' ')
  db_get keel-setup/version
  version=""
  case $RET in
    exact)
      db_get keel-setup/exact-version
      version=$RET
      case $version in
        *-*) channel=beta ;;
        *) channel=stable ;;
      esac
      ;;
    *) channel=$RET ;;
  esac
  db_get keel-setup/ssh-password
  rm -f "$STATE_DIR/ssh-password"
  if [ "$RET" = true ]; then
    touch "$STATE_DIR/ssh-password"
  fi
  {
    echo "products=$products"
    echo "channel=$channel"
    echo "version=$version"
  } >"$STATE_DIR/answers"
}
