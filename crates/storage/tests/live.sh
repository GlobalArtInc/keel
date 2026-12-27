#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

usage() {
  cat <<EOF
usage: crates/storage/tests/live.sh

Runs tests/live.rs against an S3 server that verifies signatures: the Versity
gateway over a directory, in a throwaway container of the Docker of this machine.
The server lives in a region the client does not know, so the check has to find
it. The container and its volume are removed at the end.
EOF
}

case "${1:-}" in
  "") ;;
  -h | --help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

IMAGE=mirror.gcr.io/versity/versitygw:v1.12.0@sha256:6c597c8e9f7aa4ea25ebc1c414349949d1b385a08eac84705e1ec2a876bb8158
MACHINE=keel-storage-$$
export KEEL_TEST_STORAGE_ACCESS=keel-test
export KEEL_TEST_STORAGE_SECRET=keel-test-secret
export KEEL_TEST_STORAGE_REGION=eu-test-1
export KEEL_TEST_STORAGE_BUCKET=keel-test

cleanup() {
  local status=$?
  if [ "$status" -ne 0 ]; then
    docker logs --tail 80 "$MACHINE" >&2 || true
  fi
  docker rm --force --volumes "$MACHINE" >/dev/null 2>&1 || true
}

trap cleanup EXIT
docker run --detach --name "$MACHINE" --publish 127.0.0.1::7070 --volume /data \
  --env "ROOT_ACCESS_KEY=$KEEL_TEST_STORAGE_ACCESS" \
  --env "ROOT_SECRET_KEY=$KEEL_TEST_STORAGE_SECRET" \
  "$IMAGE" --port :7070 --region "$KEEL_TEST_STORAGE_REGION" posix /data >/dev/null
KEEL_TEST_STORAGE=http://$(docker port "$MACHINE" 7070/tcp | head -n 1)
export KEEL_TEST_STORAGE

for attempt in $(seq 30); do
  if curl --silent --show-error --fail --request PUT \
    --aws-sigv4 "aws:amz:$KEEL_TEST_STORAGE_REGION:s3" \
    --user "$KEEL_TEST_STORAGE_ACCESS:$KEEL_TEST_STORAGE_SECRET" \
    "$KEEL_TEST_STORAGE/$KEEL_TEST_STORAGE_BUCKET"; then
    break
  fi
  if [ "$attempt" = 30 ]; then
    echo "live.sh: the server does not take a bucket" >&2
    exit 1
  fi
  sleep 1
done

cargo test --package keel-storage --test live -- --ignored --nocapture
