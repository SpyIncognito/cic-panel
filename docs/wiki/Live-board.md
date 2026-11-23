# Live board

The Live board shows an event's cards as a dashboard in the browser, live, with no Hardpoint
needed. Every signed-in member of an open event can open it: press **Live board** on the event
page.

![The Live board during an event: roll-ups, alerts and units with their child units nested inside](../screenshots/cic-fleet.png)

You see the same cards your seat would give you in Hardpoint, your own included. A server admin
with no role in the event sees no cards.

## What each rank sees first

The first time you open it, the board starts from a layout for your rank, built from what you can
see:

| Rank | The starter shows |
|---|---|
| Admiral | The event header; roll-ups for the event and its top units; alerts; every top unit full width, its child units nested inside; Unassigned; the timeline |
| Fleet, Wing or Ground Commander | Roll-ups for your unit and its child units; ship cards for your fleet's ships; your unit; alerts for your unit; Unassigned; the timeline |
| Captain, Squadron or Squad Commander | Your unit with its cards, the ship card for a fleet ship, its roll-up and its alerts |
| Pilot, Copilot, Crew, Soldier | Your unit with its cards (a squadron pilot's is the squadron), the ship card for a fleet ship, and its roll-up |
| Unassigned | Your own card |

![The Live board as a squadron pilot: the squadron's cards and its roll-up](../screenshots/live-board-pilot.png)

Click a card to open its detail pane: every field the member shares, with shield faces, power,
speed and altitude when they share them. Detail fields are asked of a member only while someone
has their detail pane open.

## Objects

| Object | Shows |
|---|---|
| Event header | The event's name, time left and who is connected |
| Unit | A unit's own people on top and a grid of its child units below |
| Member card | One person: status, ship, health and oxygen |
| Ship card | A ship's shields, hull and fuel |
| Roll-up | How many are up, downed or dead, for the event or a unit |
| Alerts | Who is downed or dead, newest first |
| Unassigned | Members not placed in a unit yet (shown to commanders and the admiral) |
| Timeline | Status changes and moves since the page opened |

### Units and nested grids

A unit object is a container: its lead and people on top, and its own grid below. By default the
grid holds its child units side by side (a wing holds its squadrons, a squadron its ships). You
can put member cards, ship cards, roll-ups and alerts into a unit's grid too.

- A unit's size is yours to set. It never gets smaller than its header and its own people, plus
  a strip of its grid; a grid taller than its unit scrolls inside it.
- Units nest at most 2 deep, other objects 3, so a wing can hold a squadron that holds a ship
  with its cards.
- A unit or member that appears later (someone seated during the event) joins the default grid
  it belongs to.

## Edit your board

![The Live board in Edit with the Red squadron selected](../screenshots/live-board-edit.png)

1. Press **Edit**.
2. Click an object's header to select it. The pane shows **Selected** with what it **Shows**, its
   **Look** (a unit: cards or condensed; a card: full or compact), a **Label** (up to 40
   characters), its position and size, and **Narrower** and **Wider**.
3. Under **Add objects**, the pane says where new objects go (**Add to:** the selected unit, or
   the board). Click an object to add it, or drag it onto the board or into a unit's grid.
4. **Move out to the board** and **Put back in its unit** move an object between grids.
   **Default cards inside** gives a unit back its default grid. **Remove** takes an object off.
5. **Units not on the board** lists units your layout leaves out; click one to place it.
6. Press **Done** to save it as your layout, or **Cancel**.

A board holds up to 100 objects.

## Cell size

Cells are square and keep their size: under **Layout**, choose the **Cell size**, 48, 64, 72, 80
or 96 px (72 by default). The board is 24 cells wide. A narrow window scrolls the board instead
of squeezing it.

## Layouts

Each member keeps their own layout per event. Under **Layout** in the edit pane:

| Button | What it does |
|---|---|
| **Reset to starter** | Back to the starter for your rank; Done saves it as your layout |
| **Use the event default** | Switch to the layout the admiral published, when there is one |
| **Publish as event default** | Admiral and admins only: makes your layout the event's default |
| **Revert** | Drops your unsaved changes and stays in Edit |

The toolbar says which layout you are looking at: yours, the event default, or the starter for
your rank. Someone with no layout of their own sees the event default when there is one, else
their starter.

Layouts hold positions, ids and labels only, never card data. A layout goes when its event, its
account, or its member leaving the event goes.

![The edit pane's Layout section with Publish as event default](../screenshots/live-board-publish.png)

## When the feed ends

The board does not reconnect by itself. When the feed ends, the page says why ("The live feed
ended."), for example when the event closes, you are removed or kicked, your account is disabled,
or your session ends. Reload the page to open it again.

When CIC is updated while the board is open, the page shows "A new version of CIC is available."
with **Reload**. No hard refresh is needed.

![The Live board's reload banner after an update](../screenshots/live-reload-banner.png)

## Limits

- 3 Live boards per account, 20 per address, and the server-wide limit (`CIC_LIVE_STREAMS`, 200
  by default).
- At most 4 updates a second per board; the latest card of each member wins.
- An open board counts as activity, so it keeps your session alive within the 12-hour limit.
