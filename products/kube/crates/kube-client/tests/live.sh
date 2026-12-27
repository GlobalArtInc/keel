#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../../../../.."

image="${1:?usage: live.sh <kindest/node image with its digest>}"
cluster=keel-kube-live
work=$(mktemp -d)
export KUBECONFIG="$work/kubeconfig"
trap 'kind delete cluster --name "$cluster" || true; rm -rf "$work"' EXIT

kind create cluster --name "$cluster" --image "$image" --wait 180s

workload() {
  cat <<YAML
apiVersion: apps/v1
kind: Deployment
metadata:
  name: storefront
  namespace: $1
  labels:
    kustomize.toolkit.fluxcd.io/name: apps
    kustomize.toolkit.fluxcd.io/namespace: flux-system
  annotations:
    example.com/note: written by flux
spec:
  replicas: 1
  selector:
    matchLabels:
      app: storefront
  template:
    metadata:
      labels:
        app: storefront
    spec:
      terminationGracePeriodSeconds: 1
      containers:
        - name: storefront
          image: registry.k8s.io/e2e-test-images/busybox:1.36.1-1
          command: ["sh", "-c", "while true; do echo tick $2; sleep 1; done"]
YAML
}

kubectl create namespace shop
kubectl create namespace data
for release in one two; do
  for namespace in shop data; do
    workload "$namespace" "$release" | kubectl apply --server-side --field-manager=kustomize-controller -f -
    kubectl -n "$namespace" rollout status deployment/storefront --timeout=180s
  done
done
for namespace in shop data; do
  kubectl -n "$namespace" create configmap settings --from-literal=greeting=hello
done
kubectl apply -f - <<YAML
apiVersion: apiextensions.k8s.io/v1
kind: CustomResourceDefinition
metadata:
  name: backups.example.com
spec:
  group: example.com
  scope: Namespaced
  names:
    plural: backups
    singular: backup
    kind: Backup
  versions:
    - name: v1
      served: true
      storage: true
      schema:
        openAPIV3Schema:
          type: object
YAML
kubectl wait --for=condition=Established --timeout=60s crd/backups.example.com
kubectl -n shop create secret generic db --from-literal=password=hunter2
kubectl -n shop create secret generic sh.helm.release.v1.redis.v1 --type=helm.sh/release.v1 --from-literal=release=H4sI
kubectl -n shop label secret sh.helm.release.v1.redis.v1 owner=helm name=redis version=1 status=deployed

KEEL_TEST_KUBE_SERVER=$(kubectl config view --raw -o jsonpath='{.clusters[0].cluster.server}')
KEEL_TEST_KUBE_AUTHORITY=$(kubectl config view --raw -o jsonpath='{.clusters[0].cluster.certificate-authority-data}' | base64 -d)
export KEEL_TEST_KUBE_SERVER KEEL_TEST_KUBE_AUTHORITY

manifest() {
  cargo run --quiet -p keel-kube-client --example manifest -- "$@"
}

cleanup=$(manifest cleanup)
token() {
  local found=''
  for _ in $(seq 30); do
    found=$(kubectl -n keel-access get secret keel -o jsonpath='{.data.token}' | base64 -d)
    [ -n "$found" ] && break
    sleep 1
  done
  [ -n "$found" ] && printf '%s' "$found"
}

run() {
  KEEL_TEST_KUBE_TOKEN=$(token) cargo test -p keel-kube-client --test live -- --ignored --exact "$1" | tee "$work/live.log"
  grep -q '^test result: ok\. 1 passed;' "$work/live.log"
}

prove() {
  local level=$1 token
  manifest "$@" | kubectl apply -f -
  token=$(token)
  test "$token" = "$known"
  run "$level"
}

anew() {
  bash -euc "$cleanup"
  prove "$@"
}

account() {
  kubectl --as=system:serviceaccount:keel-access:keel "$@"
}

gains() {
  for _ in $(seq 30); do
    account auth can-i "$@" && return
    sleep 1
  done
  return 1
}

refused() {
  local answer
  if answer=$(account "$@" 2>&1); then
    echo "the account was let through: $*" >&2
    return 1
  fi
  echo "$answer"
  grep -qE '^no( |$)|\(Forbidden\)' <<<"$answer"
}

kubectl apply -f products/kube/crates/kube-client/tests/former.yaml
known=$(token)
gains list deployments.apps
refused auth can-i list configmaps
prove view

anew work shop
change='{"data":{"greeting":"changed"}}'
account -n shop patch configmap settings --type=merge -p "$change"
test "$(kubectl -n shop get configmap settings -o jsonpath='{.data.greeting}')" = changed
account -n data get configmap settings
refused -n data patch configmap settings --type=merge -p "$change"
refused -n shop get secret db

anew full

anew view
refused auth can-i list backups.example.com
manifest view backups.example.com | kubectl apply -f -
gains list backups.example.com

kubectl -n shop create role terminal --verb=create,get --resource=pods/exec
kubectl -n shop create rolebinding terminal --role=terminal --serviceaccount=keel-access:keel
run terminal
kubectl -n shop delete rolebinding,role terminal

functions() {
  bash -euc "$cleanup"
  KEEL_TEST_KUBE_CONFIG="$KUBECONFIG" cargo test -p keel-kube --test kube -- --ignored --exact "live::$1" | tee "$work/live.log"
  grep -q '^test result: ok\. 1 passed;' "$work/live.log"
}

functions secrets
functions terminal
functions create
