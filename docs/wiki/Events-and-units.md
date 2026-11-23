# Events and units

An event is one op: its own fleet, with its own units, roles and members. Members of one event
never see another event's cards. Everything here is done in the portal, before the event or
during it, with no Hardpoint needed.

![The events list as an admin, with the event code and New event](../screenshots/events.png)

## Create an event (admins)

1. Open **Events**. Under **New event**, give it a **Name** (up to 40 characters) and, if you
   like, a **Description**.
2. Set when it **Starts** (in the time zone shown next to the field) and its length in hours
   (1 to 24, 3 by default). Pages then show "ends about 16:00" in each viewer's own zone.
3. Leave **Published** ticked to list it for every CIC member, or untick it for an unlisted
   event ([below](#published-or-unlisted)).
4. Press **Create as draft**.
5. On the event's page, set its admiral: choose a member and press **Set admiral**. You can choose
   yourself.
6. Build the units ([below](#the-unit-tree)), then press **Open for sign-up**.

An event goes **draft**, then **open** (members sign up, and Hardpoint connects while it is open),
then **closed** (**Close event**; **Reopen** opens it again). **Delete event** removes it and asks
for your password. Seven days after an event ends (start plus length), its data is deleted.

## Published or unlisted

| | Published | Unlisted |
|---|---|---|
| In the events list | Yes, under **Open for sign-up** | No |
| How members join | From the list, or with the event's code | With the event's code, or added by an admin or the admiral |

Change it under **Details** on the event page (admins).

## The event code

Each event can have its own code, on the event page under **Event code**: for an unlisted event,
or a one-off guest. A signed-in member
enters it under **Event code** on the Events page; a new user can sign up to the CIC with it at
`/signup` and land in the event in one step.

- **Make a code**, then **Copy** it and share it with the people you want. The panel shows how
  many each code admitted, with a history of earlier codes.
- **Rotate** replaces it; the old one stops at once. **Revoke** ends it.
- Rotating stops new sign-ups through that code only. Members already in the event stay.

The admiral and admins manage the event code.

## The unit tree

Units form one tree under the event:

| Top unit | Holds | Lead role |
|---|---|---|
| Fleet | Ships | Fleet Commander |
| Wing | Squadrons | Wing Commander |
| Ground | Squads | Ground Commander |

| Unit | Seats | Lead role |
|---|---|---|
| Ship (in a fleet) | Pilot, Copilot, Crew | Captain |
| Squadron (in a wing) | Pilots, each with a ship of their own; a Copilot on such a ship | Squadron Commander |
| Squad (in a ground force) | Soldiers | Squad Commander |

Above them all is the **Admiral**, who sees the whole event.

To build it:

1. On the event page, under **Structure**, add a top unit: choose Fleet, Wing or Ground, type its
   name and press **Add**.
2. Inside each, add its units: **Add ship** in a fleet, **Add squadron** in a wing, **Add squad**
   in a ground force.
3. Rename a unit with **Rename**, or remove it with its remove button.

A squadron's ships are made for you: when a pilot is placed in a squadron, they get a ship of
their own, named after them.

![An event's structure: the admiral, a fleet with its ship, captain and seats](../screenshots/event-structure.png)

## Roles and who sees what

- Each member sits in at most one ship, squadron or squad.
- Roles are given by the admiral, or by a commander over that unit. There is no approval step.
- A member sees their own unit. A leader also sees everything under every unit they lead.
- Pilots and copilots in a squadron see their squadron. A captain sees their ship and crew, not
  the fleet's other ships.
- The admiral sees every unit.
- A lead whose holder moved away shows "role unfilled".

| Only a server admin | The event's admiral too |
|---|---|
| Create and delete events, edit details and publishing, set or replace the admiral, the CIC sign-up code, accounts, the server page and backups | Open and close the event; units and their commanders, captains and pilots; add known users; seat and move members; remove and kick; the event code |

The admiral cannot hand the role on; an admin does. A commander works within their own unit.

## Seat members

On each ship, squadron or squad card on the event page:

1. In a row, choose a member (the list starts at **Choose member**) and their seat.
2. To seat several at once, fill more rows. With scripts on, **Add another** adds rows (up to 20);
   without, there are three.
3. Press **Seat**.

![A squadron card with three seating rows filled in](../screenshots/event-batch-seating.png)

A batch is all or none. If one row fails (outside your units, a member twice, a ship's pilot or
copilot seat twice, a seat the unit does not have), the page names it and nobody moves. An empty
row moves nobody.

You can also move a member to another unit or back to Unassigned, and set or remove captains and
commanders, on the same cards. To add someone known to the CIC who has not signed up, use
**Add to event** (an admiral who is not an admin types their exact username).

Hardpoint shows these changes in every member's fleet panel at once. Commanders using Hardpoint
can press **Open in CIC** on a member there to come straight to this page.

## Unassigned

A member can skip choosing a unit at sign-up. They are **Unassigned** until they choose one later
or someone seats them.

- The Unassigned list (names and handles only) is seen by admins, the admiral and every
  commander in the event; captains do not see it.
- While Unassigned, a member's card goes to nobody; in Hardpoint they see only their own card.

![Further down the event page: a squad, the Unassigned list and the members](../screenshots/event-unassigned.png)

## Remove and kick

In the member list on the event page:

- **Remove** takes the member out of the event. They can sign up again.
- **Kick** takes them out and bans their account from the event. Their Hardpoint is dropped
  straight away. Kicked members are listed under **Kicked** with **Lift ban**.

After a kick, the page shows **After the kick**, offering to rotate the codes they may still know
(see [Admins](Admins.md#after-a-kick)). Nothing rotates by itself.

## Watch the event

Every member of the event has a **Live board** button on the event page. See
[Live board](Live-board.md).
