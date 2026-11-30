# Hosting and deployment

CIC is one program, `cic-relay`, for Linux. The easiest way to run it is the container image built
from this repository's `Dockerfile`. This page uses `cic.example.org` as the server's name.

## Where to host it

CIC runs anywhere it can run all the time with an open TCP port for the fleet port and HTTPS for
the portal: your org's own hardware, a VPS or a VM, as a container or as the binary. A private
network or VPN only works too.

## What you need

- A Linux host with Docker (or another container runtime).
- A DNS name for the server that members can reach, such as `cic.example.org`.
- Two ports:
  - **7443, the fleet port**, for Hardpoint. Raw TCP: CIC does its own TLS here.
  - **7444, the admin port**, for the portal and the Live board. Plain HTTP: never expose it
    directly. Put it behind a proxy that terminates TLS, or keep it on localhost.

## Run the container

1. Build the image:

   ```sh
   docker build -t cic-relay .
   ```

   The build fetches crates from crates.io and the shared fleet protocol from Hardpoint's
   repository.
2. Start it:

   ```sh
   docker run -d --name cic \
     -e CIC_INVITE_HOST=cic.example.org -e CIC_INVITE_PORT=7443 \
     -e CIC_PORTAL_URL=https://cic.example.org \
     -p 7443:7443 -p 127.0.0.1:7444:7444 \
     -v cic-data:/data -v cic-backups:/backups \
     cic-relay
   ```

   The fleet port is published for everyone; the admin port only on the host's localhost, for
   your proxy.
3. Put your TLS proxy in front of port 7444 ([below](#behind-a-tls-proxy)).
4. Create the first admin from the container log within 10 minutes
   ([Admins](Admins.md#the-first-admin)).

The image is built on the official Rust 1.100.0 image (`cargo build --release --locked -p
cic-relay`) into a Debian slim image. It runs as a non-root user (uid 10001), has `wget` for its
health check on `/healthz`, and needs no secrets in variables: the server's identity key is made
in `/data` on first start. Both volumes are owned by the image's user; a new named volume takes
that ownership, and a bind mount must be writable by uid 10001.

## Environment variables

The image is set up by variables alone. A variable wins over the same key in a config file, an
empty variable counts as unset, and every value is checked as it would be in the file.

| Variable | Default in the image | What |
|---|---|---|
| `CIC_INVITE_HOST` | none: **required** | The host name connection codes carry, and the self-signed certificate's name |
| `CIC_INVITE_PORT` | the fleet port | The fleet port connection codes carry. Set it when the published port is not 7443 |
| `CIC_PORTAL_URL` | unset | The portal's public address (`https://...`), put into connection codes so Hardpoint can open an event's page (**Open in CIC**). Unset: the address the code was made on. Hardpoint takes `https` addresses only |
| `CIC_SERVER_NAME` | `CIC` | Shown to members when they connect |
| `CIC_FLEET_LISTEN` | `0.0.0.0:7443` | Where the fleet port listens |
| `CIC_ADMIN_LISTEN` | `0.0.0.0:7444` | Where the portal, `/healthz` and `/metrics` listen |
| `CIC_DATA_DIR` | `/data` | Identity key, data files, self-signed certificate |
| `CIC_BACKUP_DIR` | `/backups` | Where backups are written |
| `CIC_MAX_ACCOUNTS` | `1000` | The most accounts the CIC holds; sign-up with a code stops there (admins can still add users) |
| `CIC_SIGNUPS_PER_HOUR` | `50` | New accounts one address may sign up in an hour (1 to 1000). Lower it on a public host, so a leaked code fills the CIC more slowly |
| `CIC_LIVE_STREAMS` | `200` | Live board streams open at once over all accounts (1 to 10000) |
| `CIC_ENDED_EVENT_DAYS` | `7` | Days an event is kept after it ends; then it and all its data are deleted (1 to 365) |
| `CIC_BEHIND_TLS_PROXY` | unset (false) | `true` when the portal is reached through a proxy that terminates TLS |
| `CIC_TRUSTED_PROXY` | unset | The proxy's address, or a network (`address/prefix`), whose forwarded headers are believed |
| `CIC_TLS_CERT`, `CIC_TLS_KEY` | unset | A certificate and key for the fleet port, as paths in the container (both or neither) |
| `RUST_LOG` | `info` | Log filter |
| `CIC_RELAY_CONFIG` | unset | An optional config file under the variables |

`true` and `false` also take `1` and `0`.

## TLS on the fleet port

Hardpoint does not trust the fleet port's certificate. It trusts the server's **identity key**,
which every connection code carries, and the server proves it holds that key in a handshake bound
to the TLS session. So:

- With no certificate given, CIC makes a self-signed one for `CIC_INVITE_HOST` in
  `/data/tls`. That is fine.
- You may give your own with `CIC_TLS_CERT` and `CIC_TLS_KEY`. It can renew (every 90 days with
  ACME) without breaking anything.
- **Do not terminate TLS in front of the fleet port.** The handshake's proofs are bound to CIC's
  own TLS session, so a proxy that terminates TLS breaks every connection. A TCP passthrough
  proxy is fine.
- Choose one host name that can follow the server to another machine. Moving the server is then a
  DNS change, and nobody needs a new code.

## Behind a TLS proxy

The portal (admin port) speaks plain HTTP. In front of it, use a reverse proxy that terminates
TLS (Caddy, nginx, Traefik). Then:

1. Set `CIC_BEHIND_TLS_PROXY=true`.
2. Set `CIC_TRUSTED_PROXY` to the address the proxy connects from, such as `192.0.2.10`. If that
   address is not known in advance (a proxy in a container network), give the narrowest network
   that holds it, such as `198.51.100.0/24`.
3. Have the proxy pass `X-Forwarded-For`, `X-Forwarded-Proto` and `X-Forwarded-Host`.
4. Let only the proxy reach the admin port.

Why it matters: CIC believes those headers from the trusted address only. Anything else that can
reach the admin port from inside that network could claim any client address (and get round the
per-address sign-in limit) or any host. A network must not have host bits set
(`198.51.100.0/24`, not `198.51.100.5/24`), and `/0` is refused.

The Live board streams over Server-Sent Events at `/events/<id>/live/stream`. CIC marks that
response `X-Accel-Buffering: no`; if your proxy buffers responses anyway, turn that off for the
stream.

With the proxy set, cookies are `Secure` and `__Host-` prefixed.

## Data and backups

The `/data` volume holds:

| File | What |
|---|---|
| `identity.key` | The server's secret identity key. **Not in backups** |
| `users.json` | Accounts (argon2id password hashes), how each came in, time settings, reset code digests, Hardpoint connection state, the CIC sign-up codes |
| `events.json` | Events, units, roles, members, bans and event codes, all by user id |
| `layouts.json` | Live board layouts: positions and ids, no card data |
| `templates.json` | Event templates: details, units and seats, and members only when an admin kept them |
| `tls/` | The self-signed certificate, when you gave none |

`layouts.json` is written only when a layout is saved; a layout goes with its event, its account,
or its member leaving the event. `templates.json` is written only when a template is saved,
renamed or deleted, and loses an account when the account is deleted. Events are deleted outright
7 days after their end (start plus length), checked at start and hourly; always-on events are
never deleted by themselves. A repeating event gets its next occurrence when the current one
ends, checked every second and at start, so a series survives a long stop. An event saved with an end from before lengths loads with
the length rounded up to whole hours (1 to 24; 3 with no end), and keeps its old end in the file,
unused.

**Migration from before accounts:** on the first start after the update, `admins.json` becomes
`users.json` (each admin with `admin: true`, the same id and time settings) and is kept as
`admins.json.migrated`; pending admin invites are dropped. An `events.json` from before accounts
holds fleet keys with no account to map to, so it is kept as `events.json.migrated` and the
event store starts empty.

Sessions and the first-admin setup code are in memory only, so a restart signs everyone out of
the portal. Live cards are in memory only and never written.

**Back up:**

```sh
docker exec cic cic-relay backup
```

or press **Back up now** on the portal's **Server** page. Either writes one file,
`cic-backup-<UTC time>.json` (for example `cic-backup-20261122T203005Z.json`, with `-2`, `-3`
for more in the same second), user-only, holding a copy of every data file, to `/backups`, and prints its
path. There is no schedule built in: run the command from cron if you want one, and copy the
files off the host. Backups stay until you remove them.

**Keep a copy of `identity.key` somewhere safe**, once:

```sh
docker cp cic:/data/identity.key ./cic-identity.key
```

A server with a new identity key breaks every connection code and every Hardpoint's link to it.
Keep `/backups` on another volume than `/data`.

`docker exec cic cic-relay identity` prints the key's fingerprint and the host and port codes
carry.

## Upgrades

1. Back up (**Back up now**, or `cic-relay backup`).
2. Build the new image from the updated repository: `docker build -t cic-relay .`
3. Replace the container, keeping the same volumes and variables:

   ```sh
   docker stop cic && docker rm cic
   docker run -d --name cic ...   # the same command as before
   ```

What members notice:

- Everyone is signed out of the portal and signs in again.
- Hardpoint reconnects by itself, by its key, if the member's 12-hour connection is still good.
  Otherwise they make a new connection code.
- **No hard refresh needed.** Every script, stylesheet and image address carries the build's id
  (also at `/version`). Only those addresses are cached for long; pages are never cached. A Live
  board left open shows "A new version of CIC is available." with **Reload**.

Hardpoint and CIC speak the same fleet protocol. A Hardpoint with another major version is
refused at the handshake with a message saying which version is needed.

## Health and metrics

On the admin port:

- `GET /healthz` answers `ok`. The image's health check uses it.
- `GET /metrics` gives Prometheus counts only: connections open and total, handshakes
  completed and refused, cards relayed, refused and dropped, joins accepted and refused,
  sign-ins accepted and refused, and Live board streams open, opened and refused, with the cards
  and snapshots they sent and the cards a later one replaced. No card contents, no names.
- The image's `HEALTHCHECK` runs `wget -q -O /dev/null http://127.0.0.1:7444/healthz`; change it
  with `CIC_ADMIN_LISTEN`'s port.

Logs carry counts and errors, never card contents. The first-admin setup block goes to standard
output; everything else to standard error.

## Without a container

```sh
cic-relay init-config > cic-relay.toml   # then edit it
cic-relay check-config                   # names every problem at once
cic-relay run
```

The config keys match the variables above (see the repository README for the file's layout).
The config file is `--config <file>`, else `$CIC_RELAY_CONFIG`, else `cic-relay.toml` in the
current folder if there is one. `CIC_*` variables set keys over the file and win; with every
required key set by a variable, no file is needed. Relative paths are from the config file's
folder (the current folder without one). Unknown keys are refused. Logging follows `RUST_LOG`
(default `info`). `cic-relay run` stops cleanly on Ctrl-C or SIGTERM.

Choose one host name that can follow the server to any host: invites carry it, so moving the
server is then a deployment change, not a new code for everyone. On localhost the portal can be
used as it is; anywhere else, put it behind a proxy that terminates TLS and set `[admin]`.
