# Connecting an assistant

An assistant that speaks MCP can connect to the panel and, with a token of its own, read what a
user of the panel reads and, if you allow it, make a small set of changes. All of it is off until
an administrator turns it on, under Settings, Access, Assistant access.

## Before you connect one

Everything the assistant reads in the panel, names and e-mails of accounts included, is passed to
its model, usually on the server of its provider. Decide whether that data may leave the server.

The assistant connects only over a certificate it trusts. A panel with the self-signed certificate
of a fresh installation will be refused by it: set `tls.cert` and `tls.key` in the configuration
file of the panel, see [deploy/README.md](../../deploy/README.md). An assistant that runs in the
cloud also has to reach the panel over the internet; one that runs on your computer needs only the
network your browser uses.

## Turn access on

Open Settings, Access, Assistant access and turn on Let assistants connect. Only an administrator
can change this switch. Turning it off takes effect at once and keeps the tokens: they work again
when access is turned on.

## Issue a token

Press New token.

- **Name**: how you will tell this token from the others.
- **User**: the assistant sees and does no more than this user can. You are offered yourself and
  the users below you that you may issue a token for; the owner is never offered. A separate user
  with only the access the assistant needs is better than your own.
- **Rights**: reading is always on. Change and Delete are off unless you turn them on.
- **Lifetime**: 90 days for reading, 30 days when the token may change or delete, 365 at most.
- **Allowed networks**: the addresses the assistant connects from. A cloud assistant comes from
  the addresses of its provider, not from your computer. Empty means any address.

Issuing needs the permission `auth.assistant.manage`, which only administrators hold by default.

## Paste the configuration

The token is shown once, with the address of the panel for the assistant and a ready
configuration:

```json
{
  "mcpServers": {
    "keel": {
      "type": "http",
      "url": "https://panel.example.com/mcp",
      "headers": {
        "Authorization": "Bearer kmt_..."
      }
    }
  }
}
```

Paste it into the MCP settings of your assistant. If it asks for the address and the header
separately, take them from the same text. Keep the file that holds the token like a password. A
lost token cannot be shown again: revoke it and issue a new one.

The token travels in a header. Signing in through a browser (OAuth) is not supported.

## What the rights allow

| Right    | What the assistant may do |
|----------|---------------------------|
| Read     | Look at what is listed below, as far as the user can see it. |
| Change   | Create and edit DNS zones and records; start, stop and restart containers; restart hosting services; make a backup of the panel. |
| Delete   | Delete DNS records, one per call. |

Reading covers, where the product is installed and the user has access:

- accounts and users of the panel, with their names and e-mails, and the limits of accounts;
- DNS zones and records, zone templates, DNSSEC, primary and secondary servers, replicas and the
  report on zones;
- hosting users, sites, databases with their servers and database users, mail domains and
  mailboxes, FTP accounts, certificates, services and their software, site backups and their
  schedules;
- containers, images, networks, volumes, stacks, publications and container servers;
- the server itself: its addresses and system summary, health checks, products and components,
  statistics;
- tasks, problems, and the backups of the panel with their schedule.

Passwords, keys, files and logs are closed to assistants, and so is the audit log. No right lets an
assistant change users, accounts, settings, tokens or updates.

A backup made by an assistant is limited: not within an hour of the previous one, not more than a
few a day, and not when the backup directory is short of space. A container that its engine
deletes when it stops cannot be started, stopped or restarted by an assistant.

## Risks of the rights to change and delete

An assistant reads text that others wrote: DNS records, names, error messages. An instruction may
be hidden in that text, and the assistant may follow it as if it were yours. With the right to
change it can then, without asking anybody, rewrite a DNS record and so lead a site or its mail to
another server, stop a container or restart a service. With the right to delete it can remove DNS
records, and a deleted record does not come back. One object per call, the rate limit and the audit
log make such damage slower and visible; they do not prevent it.

Turn these rights on only when you cannot do without them, for a user with as little access as the
work needs, and for a short time.

## Limits

For each token: 20 requests at once and then one a second, 4 running at the same time, 5 changes in
any 30 seconds. A list answers 25 rows, 100 at most, and no answer is larger than 64 KiB. An
address that keeps sending wrong tokens is refused for a while.

## See what it did

In the list of tokens open the menu of a row and choose Audit log of the token. It shows the calls
of that token, reads and refusals included; in the audit log they carry `assistant:<token id>`.
Looking up which functions exist, and requests refused before any function was called, leave no
record.

## Revoke

Choose Revoke in the menu of the row and confirm. The assistant loses access at once and the token
cannot be restored. A task it has already started runs to the end, and the records of what it did
stay in the audit log. A token also ends when it expires, when its user is removed or blocked, and
when the way that user signed in is ended.

## When it does not connect

- `404`: access is turned off.
- `401`: the token is wrong, expired or revoked, or the request comes from an address outside its
  allowed networks.
- `429`: too many requests; wait the time the answer names.
- A certificate error in the assistant: the panel does not yet have a certificate the assistant
  trusts.
