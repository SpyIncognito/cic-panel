# For AI agents

A summary of CIC and the facts a tool needs to install, run or integrate with it. Each fact comes
from this repository's code and docs; the linked page holds the detail.

## Summary

CIC (Combat Information Center) is a fleet server for Star Citizen orgs, one Rust binary,
`cic-relay`, for Linux. It has a web portal (accounts, events, units, roles, a Live board) on a
plain HTTP admin port, and a TLS fleet port that Hardpoint clients connect to with a connection
code. It relays each member's status card to the members the event's unit tree allows. Cards are
held in memory only and never written. Licence: Apache 2.0, Copyright 2026 Spy Incognito Games.

## Components

| Component | What |
|---|---|
| `crates/cic-relay` | The relay and portal (`cic-relay` binary) |
| `crates/cic-relay/static` | Portal scripts and stylesheets, built into the binary; vendored gridstack |
| `fleet-proto` | The fleet wire protocol crate, from the Hardpoint repository, git tag `fleet-proto/v0.4.2` |
| `Dockerfile` | The container image |
| Hardpoint | The player app that connects to the fleet port (separate repository) |

## Install

- No published release or image: build from source. There is no release workflow in this
  repository.
- Container: `docker build -t cic-relay .`, then run with `CIC_INVITE_HOST` set, 7443 published as
  TCP, 7444 bound to localhost for a TLS proxy, and volumes at `/data` and `/backups`. See
  [Hosting and deployment](Hosting-and-deployment.md#run-the-container).
- Binary: `cargo build --release` (static: `--target x86_64-unknown-linux-musl`).
- The build fetches `fleet-proto` from `https://github.com/SpyIncognito/cic-hardpoint.git`. Until
  that repository is reachable, map it to a mirror carrying the tag with
  `git config --global url.<mirror>.insteadOf https://github.com/SpyIncognito/cic-hardpoint.git`
  (see the repository README, "The fleet-proto dependency").
- First admin: the `CIC FIRST ADMIN SETUP` block on standard output, a one-time code good for 10
  minutes. See [Admins](Admins.md#the-first-admin).
- Hosting: any host that runs it all the time, with an open TCP port for the fleet port and
  HTTPS for the portal: own hardware, a VPS or a VM.

## Command line

| Command | What |
|---|---|
| `cic-relay init-config` | Prints a config file to edit |
| `cic-relay check-config` | Names every config problem at once |
| `cic-relay identity` | The identity key, fingerprint, host and port invites carry |
| `cic-relay run` (or `cic-relay`) | Runs the relay; stops cleanly on Ctrl-C or SIGTERM |
| `cic-relay backup` | Writes one backup file to `backup_dir` and prints its path |

Config file: `--config <file>`, else `$CIC_RELAY_CONFIG`, else `./cic-relay.toml`. Keys:
`server_name`, `hostname`, `fleet_listen`, `admin_listen`, `data_dir`, `backup_dir`,
`invite_port`, `max_accounts`, `signups_per_hour`, `live_streams`, `ended_event_days`, `portal_url`, `[tls]` `cert`
and `key`, `[admin]` `behind_tls_proxy` and `trusted_proxy`. Unknown keys are refused.

## Environment variables

Each overrides its config key; an empty variable counts as unset. Defaults are the image's.
Full table: [Hosting and deployment](Hosting-and-deployment.md#environment-variables).

| Variable | Default | Notes |
|---|---|---|
| `CIC_INVITE_HOST` | required | Host name invites carry |
| `CIC_INVITE_PORT` | the fleet port | Published fleet port, when not 7443 |
| `CIC_PORTAL_URL` | unset | Portal's public `https://` address, put into connection codes |
| `CIC_SERVER_NAME` | `CIC` | |
| `CIC_FLEET_LISTEN` | `0.0.0.0:7443` | |
| `CIC_ADMIN_LISTEN` | `0.0.0.0:7444` | |
| `CIC_DATA_DIR` | `/data` | |
| `CIC_BACKUP_DIR` | `/backups` | |
| `CIC_MAX_ACCOUNTS` | `1000` | |
| `CIC_SIGNUPS_PER_HOUR` | `50` | 1 to 1000 |
| `CIC_LIVE_STREAMS` | `200` | 1 to 10000 |
| `CIC_ENDED_EVENT_DAYS` | `7` | 1 to 365 |
| `CIC_BEHIND_TLS_PROXY` | false | `true`/`false` or `1`/`0` |
| `CIC_TRUSTED_PROXY` | unset | Address or network; no host bits, not `/0` |
| `CIC_TLS_CERT`, `CIC_TLS_KEY` | unset | Both or neither |
| `RUST_LOG` | `info` | |
| `CIC_RELAY_CONFIG` | unset | Optional config file under the variables |

## Ports

| Port | Protocol | What |
|---|---|---|
| 7443 | Raw TCP, CIC's own TLS 1.3 | The fleet port, for Hardpoint. Never terminate TLS in front of it; TCP passthrough is fine |
| 7444 | Plain HTTP | The portal, Live board, `/healthz`, `/metrics`, `/version`. Only behind a proxy that terminates TLS, or on localhost |

## Health and metrics

- `GET /healthz` on the admin port: `ok`. Image `HEALTHCHECK`:
  `wget -q -O /dev/null http://127.0.0.1:7444/healthz`.
- `GET /metrics`: Prometheus text, counts only.
- `GET /version`: the build's id.

## Data locations

`data_dir` (`/data` in the image):

| File | What |
|---|---|
| `identity.key` | The server's secret ed25519 key. Not in backups; a new key breaks every invite |
| `users.json` | Accounts (argon2id hashes), how each came in, time settings, reset code digests, Hardpoint connection state, CIC sign-up codes |
| `events.json` | Events, units, roles, members, bans and event codes, by user id |
| `layouts.json` | Live board layouts: ids and positions, no card data |
| `templates.json` | Event templates: details, units and seats; members, leads and the admiral by user id only when kept. No codes or bans |
| `tls/` | The self-signed certificate, when none is given |

`backup_dir` (`/backups`): `cic-backup-<UTC time>.json`, a copy of every JSON data file. Sessions,
the setup code and live cards are in memory only. Event data is deleted 7 days after the event's
end (`ended_event_days`); always-on events have no end and are never deleted by themselves.
`events.json` stays at schema version 2: `alwaysOn`, `joinUnit` and `repeat` are optional fields,
and a file without them loads as before. There are no new settings.

## APIs and protocols

- **Fleet port:** [`PROTOCOL.md`](../../PROTOCOL.md) in this repository (the relay's side), with
  Hardpoint's `PROTOCOL.md` section 4 as the source of truth. One JSON object per line over TLS
  1.3, each at most 64 KiB; protocol major 2. Invite:
  `cic://<hostname>:<fleet port>?key=<server identity key>&connect=<token>[&portal=<portal URL>]`.
- **Live board stream:** `GET /events/<id>/live/stream`, `text/event-stream`, session cookie, no
  foreign `Origin`. Events: `snapshot` on open, then `card`, `roster` and `rollup`; a new
  `snapshot` after a structure change or when the stream falls 256 lines behind; `closed` with a
  reason (kick, removal, account disabled or deleted, session end, event closed or deleted). The
  page does not reconnect by itself. Proxies must not buffer it (`X-Accel-Buffering: no`).
- **Live board fields:** `POST /events/<id>/live/subscribe` with
  `{"fields": [...], "stream": "<id>"}`. Detail fields are asked of a sender only while someone in
  its audience has a detail pane open.
- **Live board caps:** 3 streams per account, 20 per address, `live_streams` in all; at most 4
  updates a second per stream, the latest card of each member winning.
- **Layouts:** `GET /events/<id>/layout` gives `{"own", "eventDefault"}`; `PUT` (or `POST`)
  `{"layout": ...}`, or `{"layout": null}` to clear; `PUT /events/<id>/layout/default` for the
  admiral or an admin. `schemaVersion` 3: square cells of `cell` px (48, 64, 72, 80 or 96; 72 by
  default) on 24 columns; a unit object may hold `children` on its own grid. At most 100 objects
  in 64 KiB, labels up to 40 characters; units holding objects nest at most 2 deep, other objects 3.
  Versions 1 and 2 are accepted and stored as 3.
- **Event kinds:** scheduled (start and length) or always on (no end, open from creation, members
  join and leave from the events list into an `Org` squad). The Live board snapshot's `event`
  carries `alwaysOn`; for an always-on event `startMs` is its creation and `endMs` a year from
  the snapshot, renewed on every snapshot. The fleet port sends no times, so Hardpoint needs no
  change.
- **Repeats:** a scheduled event may carry a repeat (every 1 to 90 days, 2 to 100 times or
  without end). The relay makes the next occurrence when the current one ends, checked every
  second and at start; only one future occurrence exists.
- **Templates:** `GET /templates` (admins) lists them; `POST /templates` with `op` `create`
  (`template`, `start`), `rename` (`template`, `name`) or `delete` (`template`). Saving is
  `POST /events/<id>` with `op=template_save`, `template_name` and optional `keep_members`.
- **Times:** stored as UTC milliseconds, shown in each user's zone. Pages carry
  `<time datetime>`, written out by `portal.js` in the chosen or browser zone. The tz database is
  built in (`jiff`), so the container needs no `tzdata`. Without the script, times show in the
  user's fixed zone, or in UTC with Auto. Typed times are read in the zone shown by the inputs; a
  time the clocks skip is refused, and a time that happens twice takes the earlier.

## Security facts

- Passwords: argon2id, 12 characters or more. Sign-in: 5 failures per account and 20 per address
  in 15 minutes. Sign-up: 10 wrong codes per address in 10 minutes.
- Sessions: HttpOnly, SameSite=Strict, `Secure` and `__Host-` over TLS; 30 minutes idle, 12
  hours in all. Origin check on every write.
- Connection code: 256 bits, single use, its account link lasts 12 hours, stored as a hash.
- See [Security and data](Security.md).
