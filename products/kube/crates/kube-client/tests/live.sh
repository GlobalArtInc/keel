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
known=''
prove() {
  local level=$1
  bash -euc "$cleanup"
  manifest "$@" | kubectl apply -f -
  local token=''
  for _ in $(seq 30); do
    token=$(kubectl -n keel-access get secret keel -o jsonpath='{.data.token}' | base64 -d)
    [ -n "$token" ] && break
    sleep 1
  done
  test -n "$token"
  test "$token" = "${known:-$token}"
  known=$token
  KEEL_TEST_KUBE_TOKEN="$token" cargo test -p keel-kube-client --test live -- --ignored --exact "$level" | tee "$work/live.log"
  grep -q '^test result: ok\. 1 passed;' "$work/live.log"
}

prove view
prove work shop
prove full
prove view
