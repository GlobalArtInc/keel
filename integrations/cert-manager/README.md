# cert-manager webhook for Keel

A DNS-01 solver for cert-manager that writes the challenge TXT records through the HTTP API of a
Keel installation (`POST /api/v1/call/{func}`). It is a Go module of its own, built into the image
`globalartltd/cert-manager-webhook-keel`.

What the solver does:

- `Present` finds the longest zone of the token that equals the challenge name or is its suffix
  at a label boundary, and creates the TXT record unless a TXT record with the same name and the
  same value is already there. Other TXT records on the same name are left alone, so the
  challenges of `example.net` and `*.example.net` live side by side.
- `CleanUp` deletes only the TXT records with the challenge name and the challenge value. A
  missing record or a missing zone is a success.
- TXT values travel in their quoted form, `"<key>"`, which is how Keel stores and lists them.
- Requests time out after 15 seconds, answers above 1 MiB are refused, redirects are never
  followed and proxies from the environment are not used, so the token reaches no other address.
  Errors carry the code, key and request id of Keel's answer, never the token or the whole body.

## Installing

```bash
$ helm repo add globalart https://globalartinc.github.io/helm-charts
$ helm upgrade --install -n cert-manager cert-manager-webhook-keel globalart/cert-manager-webhook-keel
```

The chart serves the API group `acme.keel.globalart.dev` and lets the webhook `get` only the
Secrets named in `tokenSecretNames` (`keel-dns01` by default) in `certManager.namespace`.

## The API token

The solver calls four functions, and the token needs no others:
`dns.zone.list`, `dns.record.list`, `dns.record.create`, `dns.record.delete`. The login that owns
the token needs the permissions `dns.zone.read` and `dns.zone.manage`.

`scope.functions` limits what the token may call, not which zones it reaches: the token sees the
zones its login sees. A token of an administrator reaches every zone of the installation, a token
of a `user` login only the zones of its own account. When all the zones the cluster issues
certificates for belong to one account, issue the token for a `user` login in that account. Limit
the token with `ipAllow` to the addresses the cluster nodes reach Keel from. The owner principal
of the control socket cannot issue tokens, so name a stored login with `--as`:

```bash
$ keel ctl auth.token.create name=cert-manager \
    'scope={"functions":["dns.zone.list","dns.record.list","dns.record.create","dns.record.delete"]}' \
    'ipAllow=["192.0.2.10/32","192.0.2.11/32"]' \
    --as <login> --out json
```

The answer shows the `kat_` token once. Store it in the namespace of cert-manager:

```bash
$ kubectl -n cert-manager create secret generic keel-dns01 --from-literal=token=kat_...
```

## ClusterIssuer

A `ClusterIssuer` reads the Secret from the cluster resource namespace of cert-manager, the
namespace the chart grants access in. An `Issuer` in another namespace would read the Secret from
its own namespace, where the chart grants nothing, so the chart does not support it.

```yaml
apiVersion: cert-manager.io/v1
kind: ClusterIssuer
metadata:
  name: letsencrypt
spec:
  acme:
    server: https://acme-v02.api.letsencrypt.org/directory
    email: hostmaster@example.net
    privateKeySecretRef:
      name: letsencrypt-account
    solvers:
      - dns01:
          webhook:
            groupName: acme.keel.globalart.dev
            solverName: keel
            config:
              url: https://keel.example.net:1500
              tokenSecretRef:
                name: keel-dns01
                key: token
```

| Field | Meaning |
|-------|---------|
| `url` | the address of the installation; `https` only |
| `tokenSecretRef` | `name` and `key` of the Secret that holds the `kat_` token; spaces and line breaks around it are trimmed |
| `caBundle` | optional, base64 of a PEM bundle; when set, only these roots are trusted, otherwise the system roots |
| `serverName` | optional, the name the certificate is verified against when `url` holds an IP address |
| `ttl` | optional, the TTL of the record, 60 to 604800 seconds, 60 by default |

Certificate verification cannot be turned off. Unknown fields are refused.

## Development

```bash
$ gofmt -l .
$ go vet ./...
$ go test ./... -race -count=1
$ podman build -t cert-manager-webhook-keel .
```

The tests run the solver against a fake of the Keel API over TLS and a fake Kubernetes client;
they need no cluster and no installation. The image is published from the tag
`cert-manager-webhook-vX.Y.Z` by `.github/workflows/cert-manager-webhook.yml`.
