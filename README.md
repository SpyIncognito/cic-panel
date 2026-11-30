# CIC (Combat Information Center)

<img src="assets/cic-emblem.png" alt="CIC emblem" width="160">

Plan your org's Star Citizen events ahead, then see the whole fleet live on the night.

**The problem:** a fleet needs one place to see who is where, live, and orgs do not want to hand
that to a central service. **The solution:** CIC is that place, hosted by the org itself. Plan an
event and its units in the portal ([Events and units](docs/wiki/Events-and-units.md)), reuse it
as a template or let it repeat, or keep an always-on event for whoever is flying; members connect
Hardpoint ([Members](docs/wiki/Members.md)) and everyone sees their part of the fleet live
([Live board](docs/wiki/Live-board.md)). Run it on your own host
([Hosting and deployment](docs/wiki/Hosting-and-deployment.md)).

## Contents

The user guide (wiki):

- [Home](docs/wiki/Home.md): what CIC is, who does what, and the flow in short.
- [Hosting and deployment](docs/wiki/Hosting-and-deployment.md): where to host, the container,
  environment variables, TLS, the proxy, data, backups and upgrades.
- [Admins](docs/wiki/Admins.md): the first admin, accounts, resets, the sign-up code and the
  Templates page.
- [Events and units](docs/wiki/Events-and-units.md): events, always-on events, templates,
  repeating events, codes, the unit tree, roles and seating.
- [Members](docs/wiki/Members.md): signing up and connecting Hardpoint.
- [Live board](docs/wiki/Live-board.md): views by rank, nested unit grids, layouts.
- [Security and data](docs/wiki/Security.md) and the [FAQ](docs/wiki/FAQ.md).
- [Coming soon](docs/wiki/Coming-soon.md): what we are working on next.
- [For AI agents](docs/wiki/For-AI-agents.md): a summary and the key facts, for tools that read
  the docs.

This README:

- [What CIC does](#what-cic-does)
- [Install](#install)
- [Tech stack and layout](#tech-stack-and-layout)
- [Build from source](#build-from-source)
- [Run without a container](#run-without-a-container)
- [For AI installers](#for-ai-installers)
- [Licence and disclaimer](#licence-and-disclaimer)

## What CIC does

CIC is a fleet server for Star Citizen orgs whose members fly with
[Hardpoint](#how-it-fits-with-hardpoint). Its purpose is simple: let an org organise an event
before it starts, and give every member the right view of the fleet while it runs.

Before the event, everything happens in CIC's web portal. Members sign up with the org's code.
An admin creates the event and names its admiral, who builds the units: fleets with their ships,
wings with their squadrons, ground forces with their squads. Members pick a unit, and the admiral
and commanders hand out roles and seats.

![An event's setup page: the structure of fleets, ships, squadrons and squads, the members, the event code and its details](docs/screenshots/cic-event.png)

On event day each member pastes a connection code into Hardpoint. CIC relays every member's status
card to the people the unit tree allows: their own unit, the leaders above it and the admiral.
The admiral sees the whole fleet at a glance, with roll-ups by unit and alerts for who is downed
or dead. Members who are not at the game PC can watch on the portal's Live board in a browser.

![The Live board as the admiral: roll-ups, alerts, a timeline and every unit with its members](docs/screenshots/cic-fleet.png)

Why it matters to an org:

- **Plan once, fly ready.** Units, roles and seats are set before anyone launches, so the event
  starts organised. Save an event as a template, or let it repeat every week.
- **Each rank sees its part.** Cards go only where the unit tree says. A server admin with no
  role in the event sees none of them.
- **Players keep control of their data.** A card carries only the fields the player chose in
  Hardpoint. CIC keeps cards in memory only and never writes them, and deletes event data 7 days
  after the event ends. An always-on event has no end and stays until an admin deletes it.
- **Host it where you like.** One Linux program or container, on your own hardware, a VPS or a
  VM.

## Install

CIC is one program, `cic-relay`, for Linux. There is no published release or image: build the
container image (or the binary) from this repository. Full steps, the proxy and backups:
[Hosting and deployment](docs/wiki/Hosting-and-deployment.md).

```sh
docker build -t cic-relay .
docker run -d --name cic \
  -e CIC_INVITE_HOST=cic.example.org -e CIC_INVITE_PORT=7443 \
  -e CIC_PORTAL_URL=https://cic.example.org \
  -p 7443:7443 -p 127.0.0.1:7444:7444 \
  -v cic-data:/data -v cic-backups:/backups \
  cic-relay
docker logs cic   # the CIC FIRST ADMIN SETUP block, with a one-time code good for 10 minutes
```

Then put a proxy that terminates TLS in front of port 7444, open the portal, and create the first
admin with the code ([Admins](docs/wiki/Admins.md#the-first-admin)).

### Where to host it

CIC needs a machine or container that runs it all the time, with two ports:

- **7443, the fleet port**, for Hardpoint: raw TCP, where CIC does its own TLS and Hardpoint pins
  the server's identity key. It needs a plain TCP path. A proxy that terminates TLS breaks every
  connection; a TCP passthrough proxy is fine.
- **7444, the admin port**, for the portal and the Live board: plain HTTP. Never publish it
  directly; put it behind a proxy that terminates TLS, or keep it on localhost.

Any host that can do both works: your own hardware, a VPS or a VM, with the container or the
binary, 7443 published as TCP, and a TLS proxy (Caddy, nginx, Traefik) serving the portal over
HTTPS. A private network or VPN only works too.

## Tech stack and layout

- **Rust** (2024 edition), one binary for Linux, on tokio. Static musl builds work.
- **Fleet port:** TLS 1.3 with rustls and an ed25519 identity key, speaking the `fleet-proto`
  protocol shared with Hardpoint ([`PROTOCOL.md`](PROTOCOL.md)).
- **Portal:** server-rendered pages over plain HTTP, argon2id passwords, strict session cookies,
  Server-Sent Events for the Live board. Plain JavaScript and CSS with no build step, built into
  the binary; the Live board's grid uses a vendored gridstack.
- **Data:** JSON files with atomic writes; no database. Time zones from the tz database built in
  (`jiff`).
- **Container:** built on the official Rust 1.100.0 image into a Debian slim image, run as a
  non-root user (uid 10001), with `wget` for its health check.

| Path | What |
|---|---|
| `crates/cic-relay` | The relay (`cic-relay` binary) |
| `crates/cic-relay/static` | The portal's stylesheets and scripts, built into the binary |
| `PROTOCOL.md` | Notes on the fleet port: invites, connect, pushes, what each role receives |
| `assets/` | `cic-emblem.png`, the full emblem for sizes above 32 px; `cic-small-mark.svg`, the small mark for 32 px and below (favicons, tray and tab icons) |
| `docs/wiki/` | The user guide |
| `docs/screenshots/` | Screenshots for this README and the guide, of a scratch relay with made-up accounts; codes shown as `XXXX-XXXX-XXXX` |
| `deny.toml` | The dependency policy for `cargo deny check` |
| `Dockerfile` | The container image |
| `tools/` | `check-identity.sh` (details that must not be published) and `check-vendored-gridstack.sh` |

## Build from source

Linux is the target (it is a server).

```sh
cargo build --release
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo deny check
node --test 'crates/cic-relay/tests/js/*.test.js'
tools/check-vendored-gridstack.sh
```

The JavaScript tests need Node 22. A static build: `rustup target add x86_64-unknown-linux-musl`,
then `cargo build --release --target x86_64-unknown-linux-musl`.

A debug build draws the Live board from a made-up fixture (`static/dev/live-fixture.json`) at
`/events/<id>/live?feed=mock`, optionally `&as=<member id>` to see another rank's view; release
builds have neither the fixture nor its route. Every script, stylesheet and image URL carries the
build's id (`?v=`, a hash of the files, also at `/version`): only those URLs are cached for long,
pages are never cached, and the Live page offers a reload when the relay runs a newer build.

### The fleet-proto dependency

The fleet protocol types live in the Hardpoint repository, as the `fleet-proto` crate, so the app
and the relay cannot drift. `crates/cic-relay/Cargo.toml` depends on it by git, pinned to a tag
(`fleet-proto/v0.4.2`), and `Cargo.lock` pins the commit. To move to a new protocol version,
tag fleet-proto in Hardpoint, change the tag here, and run `cargo update -p fleet-proto`.

The dependency names Hardpoint's GitHub repository, `https://github.com/SpyIncognito/cic-hardpoint.git`.
Until that repository is published, point the URL at a local mirror of Hardpoint with git
(`.cargo/config.toml` has Cargo fetch with the git command line, so the mapping applies):

```sh
git config --global url.<path-or-url-of-your-hardpoint-mirror>.insteadOf https://github.com/SpyIncognito/cic-hardpoint.git
```

The mirror must carry the tag. The mapping changes only where git fetches from, so `Cargo.lock`
still names the GitHub URL and `cargo build --locked` works with or without it. Once Hardpoint
is published, drop the mapping; nothing in this repository changes.

## Run without a container

```sh
cic-relay init-config > cic-relay.toml   # then edit it
cic-relay check-config                   # names every problem at once
cic-relay identity                       # the key and fingerprint invites carry
cic-relay run                            # or just: cic-relay
```

```toml
server_name = "CIC"               # shown to members when they connect
hostname = "localhost"            # the one name invites carry
fleet_listen = "127.0.0.1:7443"   # the fleet port (TLS), for Hardpoint
admin_listen = "127.0.0.1:7444"   # the admin portal, /healthz and /metrics (plain HTTP)
data_dir = "data"                 # identity key and JSON data, kept user-only
backup_dir = "backups"            # where `cic-relay backup` writes; not inside data_dir

# Optional. Without it, a self-signed certificate for hostname is made in data_dir/tls.
# [tls]
# cert = "/path/to/fullchain.pem"
# key = "/path/to/privkey.pem"

# Optional. The fleet port invites carry, when members reach it on another port.
# invite_port = 7443

# Optional. The portal reached through a proxy that terminates TLS.
# [admin]
# behind_tls_proxy = true          # cookies stay Secure and __Host- prefixed
# trusted_proxy = "192.0.2.10"     # X-Forwarded-Proto/-Host/-For believed from this address only
#                                  # (or a network, "192.0.2.0/24")
```

The config file, the `CIC_*` variables that override it, data, backups, health and metrics are in
[Hosting and deployment](docs/wiki/Hosting-and-deployment.md). The portal's HTTP API and data
files are listed in [For AI agents](docs/wiki/For-AI-agents.md).

### How it fits with Hardpoint

Hardpoint is the player app: it reads the game's local telemetry, builds the member's card
(only the fields the player chose to send), and draws the fleet panel. CIC relays those cards
between members of an event. The two share `fleet-proto`: the hello and protocol version, the
identity challenge, the card schema and its fields, the send consent and subscriptions, the
roll-up and state types, roles, and the event structure. Hardpoint can also fly without CIC, in a
peer-to-peer fleet one player hosts.

## For AI installers

A scriptable path. Facts for parsing are in [For AI agents](docs/wiki/For-AI-agents.md).

1. **Build.** `docker build -t cic-relay .` from the repository root (or `cargo build --release`
   for the binary). The build fetches `fleet-proto` from
   `https://github.com/SpyIncognito/cic-hardpoint.git` at tag `fleet-proto/v0.4.2`; if that
   repository is not reachable, map it to a Hardpoint mirror carrying the tag with
   `git config --global url.<mirror>.insteadOf https://github.com/SpyIncognito/cic-hardpoint.git`.
2. **Config.** By environment variables alone. Required: `CIC_INVITE_HOST` (the DNS name members
   reach). Usual: `CIC_INVITE_PORT` (the published fleet port, when not 7443), `CIC_PORTAL_URL`
   (`https://...`), and behind a proxy `CIC_BEHIND_TLS_PROXY=true` with the narrowest
   `CIC_TRUSTED_PROXY`. No secrets are needed.
3. **Run.** Publish 7443 as plain TCP; bind 7444 to localhost for the TLS proxy. Mount
   persistent volumes at `/data` and `/backups` (writable by uid 10001).
4. **Health check.** `GET http://127.0.0.1:7444/healthz` answers `ok`; the image's
   `HEALTHCHECK` already does this with `wget`.
5. **First admin.** Read the `CIC FIRST ADMIN SETUP` block from the container's standard output
   (`docker logs cic`) and hand the one-time code to the operator at once: it is good for 10
   minutes, once, and anyone who reads the log in that time can claim the first admin.
6. **Protect the identity.** Copy `/data/identity.key` somewhere safe
   (`docker cp cic:/data/identity.key ./cic-identity.key`). It is not in backups, and a new key
   breaks every connection code.
7. **Backups.** `docker exec cic cic-relay backup` writes to `/backups`; schedule it with cron if
   wanted.

## Licence and disclaimer

Copyright 2026 Spy Incognito Games. Licensed under the Apache License, Version 2.0; see
[`LICENSE`](LICENSE). Third-party parts keep their own licences, listed in [`NOTICE`](NOTICE).

CIC is provided "as is", without warranties or conditions of any kind, and the authors accept no
liability for any damage arising from its use (Apache 2.0, sections 7 and 8). You install, host
and run it at your own risk, and securing the host and the proxy in front of it is the operator's
job. As with any public repository, review the code before you run it.
