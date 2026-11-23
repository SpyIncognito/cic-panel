# CIC fleet port: protocol notes

How Hardpoint talks to a CIC relay. The contract is `fleet-proto` 0.4.2 (tag `fleet-proto/v0.4.2`
in the Hardpoint repository; its `PROTOCOL.md` section 4 is the source of truth). These notes say
what the relay does on its side of it. Protocol major 2. One JSON object per line over TLS 1.3,
each at most 64 KiB.

## The invite

```text
cic://<hostname>:<fleet port>?key=<server identity key>&connect=<token>[&portal=<portal URL>]
```

- `hostname`, `port`: where to connect (an IPv6 address is in brackets). The port is
  `invite_port`, else the fleet port.
- `key`: the relay's long-lived ed25519 public key, base64url without padding (43 characters).
  The app pins it. The TLS certificate is not pinned and may be self-signed or renew freely.
- `connect`: a connection token, 32 random bytes as base64url (43 characters), made with
  `fleet_proto::invite::new_connect_token` and stored only as `connect_token_digest`. It is
  pasted, never typed.
- `portal`: the portal's public address, percent-encoded (`https%3A%2F%2Fcic.example.org`):
  `portal_url` (`CIC_PORTAL_URL`) when set, else the address the code was made on (the trusted
  proxy's `X-Forwarded-Proto` and `X-Forwarded-Host` when it is behind one). An event's page is
  `<portal>/events/<event id>`, so the app can link to it. fleet-proto 0.4.1's parser skips
  query parameters it does not know, so older apps read the invite as before; the parameter is
  left out when the invite would pass fleet-proto's 512 character cap.

The portal makes them on the Account page, "Make a connection code": valid 12 hours, shown once
with its expiry in the user's time zone. Making a new one cancels the old, and drops the
account's binding and live connection at once. There is no per-event token: Hardpoint is
offered the open events the user is signed up for, listed or not, and chooses.

There is no `code=` invite here: `join` is peer to peer (a host player's app), and the relay
does not offer it.

## The session

1. TLS 1.3 to `hostname:port`. Any certificate is accepted at the TLS layer; trust comes from
   step 2, which is bound to this TLS session (see "TLS channel binding").
2. Handshake (fleet-proto `identity`, with `tls-binding`):
   - client: `clientHello {hello, key, nonce}`. Its `hello.capabilities` must include
     `tls-binding`, or the relay answers `refused {reason: "tls-binding required"}` and closes.
     A protocol major other than 2 is refused too;
   - relay: `serverHello {hello, server, key, challenge, proof}`. The relay offers `cards`,
     `subscribe`, `structure`, `connect` and `tls-binding`;
   - client: `clientProof {proof}`;
   - relay: `welcome {event: "", capabilities}`. The event is empty until `connect`.
3. `connect {token?, event?}`, within 30 seconds. Anything else is refused: `join` with "this
   is a CIC relay: connect with a connection code from its portal (join is for peer to peer)",
   no code.
   - **With a token:** the relay finds the account by the token's digest. Refused, and the
     connection closed, with `token_unknown` (no account has it), `token_spent` (used already),
     `token_expired` (12 hours after it was issued) or `revoked`. Otherwise, once the event
     below is settled, it binds the key to the account until the token's expiry, spends the
     token, and closes any other live connection of the account (or of this key). A key is one
     account's: binding it to another account drops the first one's binding.
   - **Without a token:** the key must be bound (else `unbound`), within its 12 hours (else
     `token_expired`), to an account that is not revoked (else `revoked`). This
     is how the app reconnects after a restart or a network drop.
   - **The event:**
     - `event`, when the user is in it and it is open (a reconnect sends the event it was
       in); otherwise it is ignored;
     - else, with exactly one open event the user is in, that one;
     - else `events {events}` with the open events (possibly none), sent again whenever the
       list changes, until the client sends `choose {event}`. An event not offered is refused
       with `no_such_event`. A user with no open event who is kicked from an open one is
       refused with `kicked`.
   - Too many unknown tokens from one address (10 in 10 minutes) are refused for a while.
4. `joined {event, name, member, handle, unit?, grants}`: `member` is the user id and `handle`
   the account handle. Then `structure` and `roster`, then cards.
5. Then, both ways:
   - client `card {card}`: the member's own card. Its `member` must be the key that passed the
     handshake, it must pass `Card::check`, and it must not be a `ship:` card. The relay
     rewrites `member` to the user id and `handle` to the account handle before relaying.
   - client `subscribe {subscription}`: the fields this viewer wants. Until it is sent, all fields
     the sender sends are delivered.
   - client `change {change}`: `place` and `setLead`, when fleet-proto's
     `EventStructure::may_change` allows them and the portal's own rules for the acting user
     do too. Everything else (`addUnit`, `renameUnit`, `moveUnit`, `removeUnit`, `setAdmiral`)
     is portal work. A refusal is `changeRefused {reason}` and the connection stays.
   - relay `card {card}`: another member's card, or a ship card, with only the fields this
     viewer subscribed to.
   - relay `subscribe {subscription}`: the fields asked of this member as a sender. Until a
     server asks, a sender sends every card field it consents to, the `detail.*` fields left
     out (Hardpoint's PROTOCOL.md, "Subscription"), so the relay asks for them. What it asks is
     the union of the subscriptions of the viewers attached to the event who may receive the
     member's card (fleet-proto's `card_audience`, the member included, since its ship card and
     its own app's view of its card come from what it sends); a viewer that has not subscribed
     counts as every card field. It is worked out again on every viewer's `subscribe`, every
     connect and drop, and every change to the event, and sent only when it differs from what
     the member sends now: so a viewer opening a detail view adds the `detail.*` fields, and
     closing it, leaving, or a change that takes it out of the audience drops them again. At
     most one goes to a member per 500 ms (the default card interval); a change inside that
     goes out at the next one-second tick. Consent still applies at the sender, and each viewer
     still receives only the fields it subscribed to.
   - relay `structure {structure}` (`view_for` this member) and `roster {you, members}`: after
     `joined`, and again on every change to the event or to an account in it, when what this
     member sees changed.
   - relay `refused {reason, code?}` then close: `kicked` (kicked from the event), `revoked`
     (account disabled or deleted), `unbound` (unbind, a new connection code, a password reset,
     or the key bound to another account), `token_expired` (the binding's 12 hours are over),
     or without a code: removed from the event, the event closed or deleted, connected from
     another place.
   - either `bye`.

## Who receives what

All of it is fleet-proto's `EventStructure` rules, over the structure the relay builds from the
store on every change (`Event::structure` in `src/events.rs`). The portal's "Who you see on event
day" asks the same structure, so the portal and the fleet port cannot disagree.

| Viewer | Receives cards of |
|---|---|
| Admiral | Every member placed in a unit, and every commander |
| Fleet Commander | The crews of every ship in the fleet |
| Captain | Their own ship's crew; not the fleet's other ships |
| Crew, Pilot, Copilot of a fleet's ship | Their own ship's crew and captain |
| Wing Commander | Every squadron in the wing |
| Squadron Commander, Pilots and Copilots of a squadron | The whole squadron |
| Ground Commander | Every squad in the ground force |
| Squad Commander, Soldier | Their squad |
| Unassigned | Nobody but themselves |

- **Unassigned members:** their cards go to nobody else, the admiral included. The admiral and
  the commanders (not captains) see them as roster entries only: user id, handle, and whether
  they are connected. Connecting while Unassigned works, with a view of their own card only
  until they are placed.
- **Rosters:** fleet-proto's `roster_for`. Each entry carries the user id, the account handle,
  the highest role and the unit, plus the fleet key only while that member is connected to this
  event with a live binding. Keys come only from the accounts' bindings.
- Nobody receives their own card back on the fleet port. The portal's Live page stream (a
  "watcher", see the README) receives the same cards for its user, and their own card too.
  Server admins see no cards through either unless they hold an event role.
- Watchers count in what each sender is asked for: a sender is asked for the detail fields only
  while a fleet viewer or a Live page in its card's audience subscribed to them.

## Ship cards

The relay builds one card per ship, `ship:<unit id>`, with `fleet_proto::ship_card`, from the
cards it already receives from the ship's seated members: the Pilot, else the Copilot, else the
freshest other seated member sharing ship fields (a member who is downed or dead is not a
source); then `stale` for up to 10 seconds, then
`offline`, or `not_shared`. Only the source's ship fields are copied, and the relay logs none
of them.

- It is sent when its source or state changes, on every card from its source, and as it ages
  (checked once a second).
- **Audience:** fleet-proto's `ship_card_audience` for its source, so always a subset of the
  source's own card audience. With no source (offline, not shared) the reference is the ship's
  Pilot, else its first seated member. The tests check the subset rule for every ship and seat.

## TLS channel binding

Members pin the relay's identity key, not its certificate, so both proofs also sign a value only
the two ends of one TLS session share: the TLS exporter (RFC 8446 section 7.5), label
`EXPORTER-cic-fleet-identity-v1`, no context, 32 bytes. The signed bytes are fleet-proto's
`transcript(side, challenge, clientNonce, serverKey, clientKey, Some(binding))`: 193 bytes, the
binding last. There is no fallback to unbound proofs. So the relay must end TLS itself: a TCP
passthrough proxy in front of the fleet port is fine, one that terminates TLS breaks every
handshake.

## Caps

- Cards: a burst of 20, then 10 a second per connection; more are dropped. A card line over
  16 KiB is dropped.
- Other messages: a burst of 40, then 20 a second; past that the connection is closed.
- A viewer more than 256 lines behind misses cards; a structure push it cannot take closes the
  connection.
- One connection per account and per key: a new one closes the old.
