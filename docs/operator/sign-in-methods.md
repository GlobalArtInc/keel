# Sign-in methods

Besides the password, Keel lets people sign in through Google, Microsoft, Apple, Facebook, GitHub,
GitLab, an OpenID Connect provider of your own and with passkeys. All of it is off until an
administrator adds it, under Access, Users, Sign-in methods. The password stays and cannot be
turned off. The panel registers no application anywhere for you: each installation has its own.

## Before the first method

Set `auth.shell_url` to the address people use for the panel, `https` only:

```
runuser -u keel -- keel ctl settings.set key=auth.shell_url value=https://panel.example.com
```

Passkeys need a host name there, not an IP address. Google and Apple want a public domain name. The
host has to reach the provider over `https`. One sign-in through a service takes several guest
calls: for an office behind one address raise `auth.rate.guest_per_minute` (30 by default).

## Adding a method

Press Add a method and choose the service. The form shows the redirect address,
`https://<host>/auth/callback/<id>`: enter it at the provider exactly as shown, then copy the
client id and secret into the form. Check the connection says whether the provider accepts them.
Saving turns the method on. The secret is stored encrypted and never shown again; leave the field
empty when editing to keep it.

The tests of the product run every service against a stand-in, not against the service itself: sign
in once with an account of your own before you tell others about a method.

### Google

Create a web server OAuth client as <https://developers.google.com/identity/protocols/oauth2/web-server>
describes, with the redirect address as its redirect URI. Google accepts only `https` on a domain
of the public suffix list, so an IP address or an internal name does not work. Fields: Client ID,
Client secret.

### Microsoft

Register an application (<https://learn.microsoft.com/en-us/entra/identity-platform/v2-protocols-oidc>)
with the redirect address. Fields: Directory (tenant), Client ID, Client secret. The directory is
its id or its domain, or `consumers` for personal accounts; `common` and `organizations` are
refused. Microsoft names a person differently to every application, so another application means
linking again.

### Apple

You need a Services ID with your domain and the redirect address registered, tied to an App ID with
Sign in with Apple enabled, and a private key:
<https://developer.apple.com/help/account/capabilities/configure-sign-in-with-apple-for-the-web/>.
The address must be `https` with a domain, not an IP address or `localhost`. Fields: Client ID (the
Services ID), Team ID, Key ID and Private key (.p8), the text of the file. Keel asks Apple for
neither name nor mail, so a link shows only its date. A move to another team means linking again.

### Facebook

Set up the login of an app as
<https://developers.facebook.com/docs/facebook-login/guides/advanced/manual-flow> describes, with
the redirect address, which has to match in full. Fields: Client ID (the app ID), Client secret
(the app secret). A new app is in Development mode, where only people with a role in it get in;
switching to Live asks for a display name, contact mail, terms of service address, icon, category
and purpose, and people without a role may need Advanced Access with Business Verification. Keel
reads the OpenID Connect token of Facebook, a flow Facebook still marks as being tested. Another
app means linking again.

### GitHub

Create an OAuth app (<https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/authorizing-oauth-apps>)
with the redirect address as its callback URL, and leave wildcard matching off. Fields: Client ID,
Client secret. A person is known by the number of the account, so a renamed account stays linked.
GitHub Enterprise Server is not supported.

### GitLab

Create an application with the scopes `openid` and `email` and the redirect address
(<https://docs.gitlab.com/integration/openid_connect_provider/>). Fields: Issuer address (empty
means `https://gitlab.com`, else the address of your server), Client ID, Client secret. There is
one GitLab method; add a second server as OpenID Connect.

### OpenID Connect

Create a confidential client with the authorization code flow and the redirect address. Fields: Name
on the button, Issuer address (the `issuer` of `<issuer>/.well-known/openid-configuration`), Client
ID, Client secret. ID tokens must be signed with `RS256`, `ES256` or `EdDSA`; a provider signing
with the client secret (`HS256`) is refused. You can add as many as you like. When a person links an
account, the provider shows a choice of accounts if its discovery document lists `select_account` in
`prompt_values_supported`; otherwise it asks them to sign in again.

- Keycloak: the issuer is `https://<host>/realms/<realm>`. For groups add a Group Membership mapper
  with the claim name `groups`; with Full group path on, as it is by default, the group reads
  `/staff`, not `staff`.
- Authentik: the issuer is `https://<host>/application/o/<slug>/`. Keep the issuer mode per provider
  and give the provider a signing key, or it signs with the secret. Groups come with `profile`.

### Passkeys

Choose Turn on in the menu of the Passkeys row. Each person then adds their own on the Security
page, up to 20, and signs in with a fingerprint, face or PIN, without a password or a code. On a
panel opened at another address than `auth.shell_url`, Add and Link lead to the right one. A
passkey belongs to the host of `auth.shell_url`: after a change of host the old ones are marked
"added for another address" and have to be added again.

## Who gets in

Linked logins (the default). Nobody gets in by having the same mail address or name. A person signs
in with the password, opens Security in the menu under their name, presses Link beside the service,
gives the password (and the code, if set up) and signs in there. A letter about it goes to their
confirmed mail address. A login has one account of a service, and an account belongs to one login.

Members of a group (OpenID Connect only). Enter the value of the `groups` claim, with exactly the
same case; it is checked at every sign-in. Turn on Create a login to make a login at the first
sign-in, in the account and at the level you choose (`admin` only in the root account, `reseller`
only in a reseller account). The name is `preferred_username` in lower case, up to 64 of `a-z 0-9
. _ @ + -`; `owner`, `guest`, `peer-*` and `plugin-*` are not given. A name that exists is refused,
never merged: that person signs in with the password and links the account. A created login has no
password and links nothing itself. Whoever manages a group that creates `admin` logins manages this
installation.

Changing a method from Members of a group to Linked logins stops the check of the group: every login
it created stays linked and gets in again, those taken out of the group included. Delete the logins
that should not come back first.

## Second factor

After a service Keel asks for its own code from every login that set one up. Trust the one of the
provider skips it: Keel reads no proof of it, so choose this only when you know the provider asks
for one. A passkey needs no code.

## Changing, turning off

Turn off stops the method at once and ends the sessions and API tokens it opened; links stay. It is
always allowed. Delete removes the links too and is refused while a login would be left with no way
in. A new client id removes the links unless you choose Keep. The service and its address cannot be
changed: add another method.

## When it does not work

| What you see | Cause and remedy |
|---|---|
| the provider shows its own error page | the redirect address differs; compare it character by character, and after changing `auth.shell_url` update it everywhere |
| did not answer | the host cannot reach the provider, does not trust its certificate, or it takes over a few seconds |
| refused the sign-in | wrong client id or secret; use Check the connection |
| did not pass the check | `algorithm`, `signature`, `key`: the signing key of the provider; `issuer`: the address differs; `expired`: compare the clocks; `format`: no ID token came |
| the issuer address does not fit | not `https`, no discovery document, another `issuer` in it, or a shared Microsoft directory |
| this sign-in is no longer valid | older than 10 minutes, used twice, begun in another browser, or the method was edited or Keel restarted meanwhile: start again |
| did not say which groups you are in | no `groups` claim reaches Keel |
| the method needs attention | `auth.shell_url` is not `https`, or the secret does not open after a restore without the data key: enter it again |

## Letting someone go

Delete the login under Access, Users. Its password, linked services, passkeys, second factor,
sessions and API tokens go with it. A token they created for another login while entered as that
login stays: revoke it under Access, API tokens.

For a login created from a group, first take the person out of the group at the provider, then
delete the login. Deleting alone is not enough, because their next sign-in creates it again; the
group alone is not enough either, because API tokens stay and a session already open stands until
its own end:

| Session | Ends without a request after | Ends at the latest after |
|---------|------------------------------|--------------------------|
| ordinary | 30 minutes, `auth.session.idle_minutes` | 12 hours, `auth.session.absolute_hours` |
| kept on the device at the person's wish | 30 days, `auth.session.remember_days` | 90 days, `auth.session.remember_max_days` |

To end them at once without deleting the login, revoke them under Access, Users, Sessions, or
suspend the account, which ends the sessions of everyone in it. With `auth.session.remember_days`
set to 0 the sign-in page no longer offers to keep a session, and one already kept goes over to the
ordinary 30 minutes with its next request. The latest end of an open session is fixed at the
sign-in and no setting moves it: a kept one in constant use stands until its 90th day all the same.
After a theft or a leak do not wait for the settings, revoke the sessions.

## A taken-over login

Run as the user `keel`, with the id of the login from `keel ctl keel.principal.list`:

```
read -rs NEW
runuser -u keel -- keel ctl auth.password.set principal=<id> password="$NEW"
unset NEW
runuser -u keel -- keel ctl auth.identity.unlink principal=<id>
runuser -u keel -- keel ctl auth.token.list --out json
runuser -u keel -- keel ctl auth.token.revoke id=<token id>
runuser -u keel -- keel ctl auth.session.list
runuser -u keel -- keel ctl auth.session.revoke id=<session id>
```

1. Password. Type it after `read -rs NEW`, which shows nothing and keeps it out of the shell
   history. A new one ends every session of the login and, if it had a password, removes its linked
   services and passkeys with what they opened.
2. Links and keys. `auth.identity.unlink` removes what is left, which matters for a login that had
   no password before step 1. The panel has no button for it.
3. Tokens. Those created in a password session survive step 1: revoke every one with the
   `principalId` of the login, and if it could enter other logins, look at their new tokens too.
4. Sessions. Check that none is left.

Then check the mail address, since reset links go there (`auth.address.set principal=<id>
value=<address>`), remove a second factor somebody else set up (`auth.totp.disable
principal=<id>`), and secure the account at the provider. If the provider itself is in doubt, turn
the method off; after an administrator's login, look over the methods too. Sign-ins are listed in
the audit log under Server.
