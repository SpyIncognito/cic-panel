# Security and data

CIC keeps little: accounts, events and their structure. Status cards pass through it and are
never stored. Public hosting is supported; securing the host and the proxy in front of it is the
operator's job, and the defaults stay strict whichever way you deploy.

## What CIC keeps

| Kept | Where | Notes |
|---|---|---|
| Accounts | `users.json` | Username, handle, an argon2id password hash, how the account came in, time settings, reset code digests, Hardpoint connection state |
| Sign-up codes | `users.json`, `events.json` | The CIC sign-up code and event codes (60 bits each), in plain text so an admin can show them again |
| Events | `events.json` | Events, units, roles, members and bans, all by user id |
| Live board layouts | `layouts.json` | Object ids, kinds, positions and labels only |
| Event templates | `templates.json` | Details, units and seats; members, leads and the admiral by user id only when the admin kept them |
| Server identity | `identity.key` | The secret key Hardpoint pins. Not in backups |

Not kept:

- **Status cards are never stored.** CIC holds the latest cards in memory to pass them on, and
  nothing else. Logs and metrics carry counts and errors, never card contents.
- **Connection codes** are stored only as a hash, and spent on first use.
- **Sessions and the first-admin setup code** live in memory only. A restart signs everyone out.

**Event data is deleted 7 days after the event ends** (its start plus its length; the host can
set 1 to 365 days with `CIC_ENDED_EVENT_DAYS`), checked at start and every hour. An always-on
event has no end: it keeps its members and units, never who flew when, until an admin deletes
it.

Even the cards only carry what each player chose to send. That choice is made in Hardpoint,
field by field, before anything leaves the player's PC, so CIC never receives a field the player
left off.

## Who receives a card

A card goes only to members of the same event, and only to those the unit tree allows: the
member's own unit, the leaders above it and the admiral. An Unassigned member's card goes to
nobody. A ship card goes only to people who could see its source's own card. The Live board
follows the same rules. A server admin with no role in an event receives none of its cards.

## The fleet port

- TLS on the fleet port, done by CIC itself.
- Hardpoint pins the server's identity key from the connection code, not the TLS certificate.
  The server proves the key in a handshake bound to the TLS session, so a machine in the middle
  with a certificate of its own cannot pass it on.
- A connection code is 256 bits, used once, and its link to an account lasts 12 hours. A new
  code drops the account's old link at once; so do a kick, revoke or password reset.
- Rate and size caps per connection.

## The portal

- **Passwords**: argon2id, 12 characters or more.
- **Sign-in limits**: 5 failures per account and 20 per address in 15 minutes.
- **Sign-up limits**: 10 wrong codes per address in 10 minutes; `CIC_SIGNUPS_PER_HOUR` new
  accounts per address an hour (50 by default); at most `CIC_MAX_ACCOUNTS` accounts (1000 by
  default). "Username taken" tells anyone holding a code which names exist; that is accepted,
  as the roster sits behind the code.
- **Sessions**: cookies that are HttpOnly and SameSite=Strict, `Secure` and `__Host-` prefixed
  over TLS; 30 minutes idle or 12 hours in all, for admins and members alike; a new session at
  every sign-in.
- **Writes**: an Origin check on every one.
- **Dangerous actions**: deleting an event or an account asks for the password again.
- **Password reset**: no email and no link. An admin's one-time code, valid 10 minutes, which
  also stops the old password and ends the user's sessions and Hardpoint link.
- **First admin**: a one-time setup code printed to standard output, valid 10 minutes, never
  written to disk or the log stream.
- **Live board**: 3 streams per account, 20 per address, `CIC_LIVE_STREAMS` in all.

## Codes and leaks

| If this leaks | Do this |
|---|---|
| The CIC sign-up code | **Rotate** or **Revoke** it on Accounts. Only new sign-ups stop; known users stay. The Accounts page shows who came in with which code |
| An event code | **Rotate** or **Revoke** it on the event page. Members already in stay |
| A member's password | **Reset** the account: the old password stops at once |
| A connection code | The member makes a new one; it cancels the old one and drops any Hardpoint it linked |

After a kick, the event page offers to rotate the codes the kicked member may know. Nothing
rotates by itself.

## The operator's part

- Never publish the admin port (7444) directly. Reach it through a proxy that terminates TLS, set
  `CIC_BEHIND_TLS_PROXY` and the narrowest `CIC_TRUSTED_PROXY`, and let only the proxy reach it.
- Publish the fleet port (7443) as plain TCP, never through a proxy that terminates TLS.
- Keep the container log private during first-admin setup.
- Keep a copy of `identity.key` somewhere safe, and copy backups off the host.

See [Hosting and deployment](Hosting-and-deployment.md).
