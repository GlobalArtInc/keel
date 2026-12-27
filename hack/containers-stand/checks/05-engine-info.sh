#!/usr/bin/env bash
cd "$(dirname "$0")/.." || exit 1
# shellcheck source=hack/containers-stand/lib.sh
. lib.sh
engine_env
owns info

note info "engine" "$ENGINE $VERSION, format $FORMAT, API $API"
note info "image store" "images measured under ${GRAPH_ROOT}${DOCKER_ROOT_DIR:+ (volumes under $DOCKER_ROOT_DIR)}${STORAGE_DRIVER:+, driver $STORAGE_DRIVER}"
note info "userns-remap" "$USERNS_REMAP"

verdict info "the engine answers on its unix socket" \
  "the daemon replied to /info" "the daemon did not reply to /info" \
  api GET /info -o /dev/null

if [ "$FORMAT" = podman ]; then
  idmap=$(podman info --format '{{.Host.IDMappings.GIDMap}}' 2>/dev/null || true)
  note info "rootful id mappings" "Host.IDMappings.GIDMap=${idmap:-none}"
fi

if [ "$ENGINE" = docker-deb ]; then
  note info "docker cli package" \
    "on Debian 13 the docker command ships in the separate package docker-cli; keel containers setup must install it beside docker.io"
fi
