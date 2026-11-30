# CIC (Combat Information Center)

Plan your org's Star Citizen events ahead, then see the whole fleet live on the night.

**The problem:** a fleet needs one place to see who is where, live, and orgs do not want to hand
that to a central service. **The solution:** CIC is that place, hosted by the org itself. Plan an
event and its units in the portal ([Events and units](Events-and-units.md)), reuse it as a
template or let it repeat, or keep an always-on event for whoever is flying; members connect
Hardpoint ([Members](Members.md)) and everyone sees their part of the fleet live
([Live board](Live-board.md)). The operator runs it on the org's own host
([Hosting and deployment](Hosting-and-deployment.md)).

CIC is a fleet server for Star Citizen orgs whose members fly with
[Hardpoint](#how-it-fits-with-hardpoint). It exists so an org can organise an event before it
starts, and so every member gets the right view of the fleet while it runs. It has two parts:

- **The portal**, a website where members sign up, and admins and admirals plan events: units,
  roles and who sits where. Everything before the event happens here, with no Hardpoint needed.
- **The relay**, which Hardpoint connects to on event day. It passes each member's status card to
  the people in the event who may see it, as their seat and role allow.

Before the event, the admiral builds the units: fleets with their ships, wings with their
squadrons, ground forces with their squads. Members pick a unit, and the admiral and commanders
hand out roles and seats, all on one event page.

![An event's setup page: the structure of fleets, ships, squadrons and squads, the members, the event code and its details](../screenshots/cic-event.png)

On the night, each member pastes a connection code into Hardpoint and their card flows to their
own unit, the leaders above it and the admiral. The admiral sees the whole fleet at a glance, with
roll-ups by unit and alerts for who is downed or dead. The portal's **Live board** shows the same
cards in a browser, for members who want to watch without Hardpoint.

![The Live board as the admiral: roll-ups, alerts, a timeline and every unit with its members](../screenshots/cic-fleet.png)

Why orgs run it:

- **Plan once, fly ready.** Units, roles and seats are set before anyone launches. Save an
  event as a template, or let it repeat every week.
- **Each rank sees its part.** Cards go only where the unit tree says; a server admin with no
  role in the event sees none of them.
- **Players keep control of their data.** A card carries only the fields the player chose in
  Hardpoint. Cards are kept in memory only and never written, and event data is deleted 7 days
  after the event ends. An always-on event has no end and stays until an admin deletes it.
- **Host it where you like.** One Linux program or container, on your own hardware, a VPS or a
  VM.

## Who does what

| Who | What they do | Page |
|---|---|---|
| The operator | Runs the server: container, ports, TLS, backups, upgrades | [Hosting and deployment](Hosting-and-deployment.md) |
| Admins | Accounts, sign-up codes, events, templates, the server page | [Admins](Admins.md) |
| The admiral (per event) | Builds the event's units, seats members, gives roles, runs the event | [Events and units](Events-and-units.md) |
| Commanders and leads | Seat and move members within their own unit | [Events and units](Events-and-units.md) |
| Members | Sign up, pick a unit, connect Hardpoint on the day | [Members](Members.md) |
| Everyone in an event | Watch it on the Live board, arrange it their way | [Live board](Live-board.md) |

Also: [Security and data](Security.md), the [FAQ](FAQ.md), [Coming soon](Coming-soon.md), and
[For AI agents](For-AI-agents.md), a summary and the key facts for tools that read these docs.

## The flow in short

1. The operator deploys CIC and creates the first admin.
2. An admin shares the CIC sign-up code (in your org's channel, for example).
3. Members sign up in the portal with that code.
4. An admin creates an event and sets its admiral. The admiral builds the units.
5. Members sign up for the event and pick a unit. The admiral and commanders give roles and fix
   seats.
6. On event day each member makes a connection code on their Account page and pastes it into
   Hardpoint. Their cards flow to whoever may see them.
7. Seven days after the event ends, its data is deleted. A repeating event has made its next
   occurrence by then; an always-on event never ends.

## How it fits with Hardpoint

Hardpoint is the player's app on Windows. It reads the game's local telemetry API, builds the
member's card from only the fields the player chose to send, and draws the fleet panel and the
Fleet tab. CIC relays those cards between members of an event. The two share one fleet protocol,
so they stay in step.

Hardpoint can also fly without CIC: one player can host a small peer-to-peer fleet from their own
app. CIC is for orgs that want events planned ahead, with units, roles and a portal.

## Licence and disclaimer

Copyright 2026 Spy Incognito Games. Licensed under the Apache License, Version 2.0; see
[`LICENSE`](../../LICENSE) and [`NOTICE`](../../NOTICE).

CIC is provided "as is", without warranties or conditions of any kind, and the authors accept no
liability for any damage arising from its use (Apache 2.0, sections 7 and 8). You install, host
and run it at your own risk, and securing the host and the proxy in front of it is the operator's
job. As with any public repository, review the code before you run it.
