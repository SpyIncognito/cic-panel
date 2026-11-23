// The Live page's model and renderers: node --test crates/cic-relay/tests/js
const test = require("node:test");
const assert = require("node:assert/strict");
const L = require("../../static/cic-live.js");
const UG = require("../../static/unit-grid.js");
const M = require("../../static/dev/cic-feed-mock.js");
const fixture = require("../../static/dev/live-fixture.json");

const card = (over) => ({
  schema: 1, member: "u-a", handle: "Talon", sharing: { ship: true, character: true, detail: false }, state: "UP", status: "UP", ageMs: 3000,
  fields: { "ship.name": { text: "Idris Vigilant", tone: "info" }, "ship.hull": { text: "81%", tone: "ok", fraction: 0.81 }, "char.health": { text: "12%", tone: "bad", fraction: 0.12 } },
  ...over,
});
const handleOf = (fx, h) => fx.roster.find((r) => r.handle === h).member;
const viewAs = (handle) => {
  const me = handleOf(fixture, handle);
  const v = M.viewFor(fixture, me);
  return { me, raw: v, view: L.viewOf(v.structure, v.roster, me) };
};

test("a member card shows each status with its tone, bars and age", () => {
  for (const [st, text] of [["UP", "Up"], ["DOWNED", "Downed"], ["DEAD", "Dead"], ["OFFLINE", "Offline"], ["RESPAWNED", "Respawned"]]) {
    const html = L.cardBlock(card({ status: st }), { seat: "pilot", ageMs: 65000 });
    assert.match(html, new RegExp(`^<div class="fcard" data-member="u-a" data-st="${st}" data-seat="pilot">`));
    assert.match(html, new RegExp(`<span class="chip" data-st="${st}">${text}</span>`));
    assert.match(html, /updated 1 min ago/);
  }
  const html = L.cardBlock(card(), {});
  assert.match(html, /<span class="fbar t-ok"><i data-frac="0.81"><\/i><\/span><span class="v t-ok">81%<\/span>/);
  assert.match(html, /<span class="v t-bad">12%<\/span>/);
  assert.match(html, /Idris Vigilant/);
  assert.ok(!/style=/.test(html), "no inline styles under the CSP");
  assert.match(L.cardBlock(card({ status: "WEIRD" }), {}), /data-st="UNKNOWN"/);
});

test("card text is escaped and fractions are clamped", () => {
  const html = L.cardBlock(card({ handle: "<img src=x>", fields: { "char.health": { text: "\"1\"", tone: "evil", fraction: 7 } } }), {});
  assert.ok(!html.includes("<img"));
  assert.match(html, /&lt;img src=x&gt;/);
  assert.match(html, /data-frac="1"/);
  assert.match(html, /t-unknown/);
});

test("a ship card carries its source label; a missing card says why", () => {
  const ship = fixture.cards.find((c) => c.member === "ship:u3");
  const html = L.cardBlock(ship, { ageMs: 2000 });
  assert.match(html, /<span class="shiptag">SHIP<\/span><span class="who">Idris Resolute<\/span>/);
  assert.match(html, /<span class="sub src" data-kind="standing_in">via Marrow, standing in<\/span>/);
  assert.match(L.cardBlock(null, { handle: "Gale", connected: false }), /data-st="OFFLINE".*not connected yet/);
  assert.match(L.cardBlock(null, { handle: "Gale", connected: true }), /no card yet/);
});

test("condensed rows show status, handle, seat and health or hull", () => {
  const row = L.cardBlock(card({ status: "DOWNED" }), { condensed: true, seat: "crew", ageMs: 4200 });
  assert.match(row, /^<div class="arow" data-member="u-a" data-st="DOWNED"/);
  assert.match(row, /<small>Crew<\/small>/);
  assert.match(row, /12%/);
  assert.match(row, /4 s/);
  const ship = L.cardBlock(fixture.cards.find((c) => c.member === "ship:u2"), { condensed: true });
  assert.match(ship, /SHIP.*via Talon \(Pilot\)/);
});

test("a card past the stale window draws OFFLINE at once", () => {
  const c = card({ status: "DOWNED" });
  assert.equal(L.liveCard(c, L.STALE_MS).status, "DOWNED");
  assert.equal(L.liveCard(c, L.STALE_MS + 1).status, "OFFLINE");
  assert.equal(c.status, "DOWNED", "the received card is left as it came");
  assert.match(L.cardBlock(L.liveCard(c, 41000), {}), /data-st="OFFLINE"/);
  assert.ok(L.DETAIL_FIELDS.every((f) => f.startsWith("detail.")) && !L.CARD_FIELDS.some((f) => f.startsWith("detail.")));
});

test("tiers come from the top role", () => {
  assert.equal(L.tierOf("admiral"), "admiral");
  assert.equal(L.tierOf("wing_commander"), "commander");
  assert.equal(L.tierOf("captain"), "lead");
  assert.equal(L.tierOf("squad_commander"), "lead");
  assert.equal(L.tierOf("soldier"), "seat");
  assert.equal(L.tierOf(undefined), "unassigned");
});

test("each tier gets its starter layout; its units get their default grids when used", () => {
  const kinds = (layout) => layout.objects.map((o) => `${o.kind}${o.bind ? `:${o.bind}` : ""}`);
  let n = 0;
  const used = (layout, view) => { const l = JSON.parse(JSON.stringify(layout)); UG.fillDefaults(l.objects, view, { nextId: () => `d${++n}` }); return l; };
  const unitIn = (list, bind) => list.find((o) => o.kind === "unit" && o.bind === bind);
  const grid = (o) => o.children.map((c) => [c.bind, c.x, c.y, c.w]);

  const { view } = viewAs("Halberd");
  const adm = L.starterLayout(view);
  assert.equal(adm.cell, 72);
  assert.deepEqual(kinds(adm).sort(), ["alerts", "header", "rollup", "rollup:u1", "rollup:u11", "rollup:u4", "timeline", "unassigned", "unit:u1", "unit:u11", "unit:u4"].sort());
  for (const o of adm.objects.filter((x) => x.kind === "unit")) {
    assert.equal(o.w, 24, "top units run full width");
    assert.equal(o.children, undefined, "a starter saves no default grid");
  }
  const a = used(adm, view);
  assert.deepEqual(grid(unitIn(a.objects, "u1")), [["u2", 0, 0, 12], ["u3", 12, 0, 12]], "the fleet's two ships side by side");
  const wing = unitIn(a.objects, "u4");
  assert.deepEqual(grid(wing), [["u5", 0, 0, 12], ["u8", 12, 0, 12]], "the wing's squadrons side by side");
  assert.deepEqual(grid(unitIn(wing.children, "u5")), [["u6", 0, 0, 6], ["u7", 6, 0, 6]], "each squadron's ships on its own 12 columns");
  assert.deepEqual(unitIn(unitIn(wing.children, "u5").children, "u6").children, [], "a ship holds an empty grid");
  assert.deepEqual(grid(unitIn(a.objects, "u11")), [["u12", 0, 0, 12], ["u13", 12, 0, 12]], "the ground force's squads");
  assert.deepEqual(L.serializeLayout(a), adm, "default grids nobody edited are not saved");

  const fcv = viewAs("Corsair").view;
  const fc = L.starterLayout(fcv);
  assert.ok(kinds(fc).includes("ship:ship:u2") && kinds(fc).includes("ship:ship:u3") && kinds(fc).includes("unassigned") && kinds(fc).includes("unit:u1"));
  assert.equal(unitIn(fc.objects, "u1").w, 18);
  assert.deepEqual(grid(unitIn(used(fc, fcv).objects, "u1")), [["u2", 0, 0, 9], ["u3", 9, 0, 9]]);
  const capv = viewAs("Bastion").view;
  const cap = L.starterLayout(capv);
  assert.deepEqual(kinds(cap), ["header", "unit:u2", "ship:ship:u2", "rollup:u2", "alerts:u2"]);
  assert.deepEqual(used(cap, capv).objects[1].children, [], "a ship's own grid starts empty");
  const sqv = viewAs("Jinx").view;
  const sqn = L.starterLayout(sqv);
  const u5 = unitIn(used(sqn, sqv).objects, "u5");
  assert.equal(u5.w, 16, "a squadron commander's board is the squadron");
  assert.deepEqual(u5.children.map((o) => [o.bind, o.look, o.x, o.w]), [["u6", "cards", 0, 8], ["u7", "cards", 8, 8]]);
  const crew = L.starterLayout(viewAs("Rook").view);
  assert.deepEqual(kinds(crew), ["header", "unit:u2", "ship:ship:u2", "rollup:u2"]);
  const loose = viewAs("Wanderer");
  assert.deepEqual(kinds(L.starterLayout(loose.view)), ["header", `member:${loose.me}`]);
  for (const [l, v] of [[adm, view], [fc, fcv], [cap, capv], [sqn, sqv], [crew, viewAs("Rook").view]]) {
    const filled = used(l, v);
    assert.deepEqual(L.layoutProblems(L.serializeLayout(filled)), []);
    UG.walk(filled.objects, (o, depth, parent) => assert.ok(o.x + o.w <= (parent ? parent.w : 24), `${o.kind} fits`));
  }
});

test("starters and their default grids are tall enough that no unit's grid scrolls at the default cell size", () => {
  const cell = UG.DEFAULT_CELL;
  for (const handle of ["Halberd", "Corsair", "Kestrel", "Ironside", "Bastion", "Jinx", "Granite", "Rook", "Wanderer"]) {
    const { view } = viewAs(handle);
    const px = L.detailsPx(view);
    const l = JSON.parse(JSON.stringify(L.starterLayout(view)));
    UG.fillDefaults(l.objects, view, { nextId: () => "x", cell, detailsPx: px });
    let containers = 0;
    UG.walk(l.objects, (o, depth) => {
      if (o.kind !== "unit") return;
      const u = view.byId.get(o.bind);
      const own = UG.unitMinRows(px(u, o.w * cell, o.look, UG.mayHold(o, depth)), false, cell);
      const grid = (o.children || []).reduce((m, c) => Math.max(m, c.y + c.h), 0);
      if (grid) containers += 1;
      assert.ok(own + grid <= o.h, `${handle}: ${u.name} is ${o.h} rows, its people take ${own} and its grid ${grid}`);
      assert.equal(o.h, UG.naturalRows(o.bind, view, { cols: o.w, cell, detailsPx: px, look: o.look, depth }), `${handle}: ${u.name} at its natural height`);
    });
    if (["Halberd", "Corsair", "Kestrel", "Ironside", "Jinx"].includes(handle)) assert.ok(containers > 0, `${handle}'s starter holds a unit grid`);
  }
  const { view } = viewAs("Halberd");
  const fleet = L.starterLayout(view).objects.find((o) => o.kind === "unit" && o.bind === "u1");
  assert.ok(fleet.h >= 4, "the fleet is taller than one row: its ships show below it");
});

test("a default grid: 4 across at most, none under 6 columns, as wide as its unit", () => {
  const units = [{ id: "w", kind: "wing", name: "W" }, ...Array.from({ length: 6 }, (_, i) => ({ id: `s${i}`, kind: "squadron", name: `S${i}`, parent: "w", seats: [] }))];
  const view = L.viewOf({ admiral: "a", units, unassigned: [] }, [], "a");
  let n = 0;
  const kidsAt = (w) => { const objects = [{ id: "o", kind: "unit", x: 0, y: 0, w, h: 3, bind: "w" }]; UG.fillDefaults(objects, view, { nextId: () => `d${++n}` }); return objects[0].children; };
  const wide = kidsAt(24);
  assert.deepEqual(wide.map((o) => [o.x, o.w]), [[0, 6], [6, 6], [12, 6], [18, 6], [0, 6], [6, 6]]);
  assert.ok(wide[4].y > wide[0].y, "the fifth starts a new row");
  assert.deepEqual(kidsAt(12).map((o) => [o.x, o.w]).slice(0, 4), [[0, 6], [6, 6], [0, 6], [6, 6]], "two across at 12: a child under 6 cells cuts its rows short");
  assert.deepEqual(kidsAt(6).map((o) => o.w), [6, 6, 6, 6, 6, 6], "one across in a narrow unit");
});

test("the fixture: 30 members, two Idris, two squadrons, two squads, some downed and dead", () => {
  assert.equal(fixture.roster.length, 30);
  const kinds = fixture.structure.units.map((u) => u.kind);
  assert.equal(kinds.filter((k) => k === "squadron").length, 2);
  assert.equal(kinds.filter((k) => k === "squad").length, 2);
  assert.equal(fixture.structure.units.filter((u) => u.name.startsWith("Idris")).length, 2);
  const st = fixture.cards.map((c) => c.status);
  for (const s of ["DOWNED", "DEAD", "OFFLINE", "UP"]) assert.ok(st.includes(s), s);
});

test("the mock filters the fixture to the viewer's view", () => {
  const cap = viewAs("Bastion").raw;
  const crewOfVigilant = fixture.structure.units.find((u) => u.id === "u2").seats.map((s) => s.member);
  for (const c of cap.cards) assert.ok(c.member === "ship:u2" || crewOfVigilant.includes(c.member) || c.member === handleOf(fixture, "Bastion"), c.handle);
  assert.deepEqual(cap.structure.unassigned, []);
  const loose = viewAs("Wanderer").raw;
  assert.deepEqual(loose.cards.map((c) => c.handle), ["Wanderer"]);
  const adm = viewAs("Halberd").raw;
  assert.ok(!adm.cards.some((c) => c.handle === "Wanderer"), "Unassigned stay names only");
  assert.equal(adm.structure.unassigned.length, 2);
  const r = M.rollup("Crew", ["UP", "DOWNED", "DEAD", "OFFLINE", "RESPAWNED"]);
  assert.equal(r.text, "2/5 Crew up, 1 downed, 1 dead, 1 offline");
});

test("alerts and the timeline come from status changes seen on this page", () => {
  const t = L.tracker();
  assert.equal(t.card(card({ member: "a", status: "UP" }), 1000), null, "a first card is no change");
  t.card(card({ member: "b", status: "DEAD" }), 1000);
  const e = t.card(card({ member: "a", handle: "Talon", status: "DOWNED" }), 5000, "Idris Vigilant, Crew");
  assert.deepEqual(e, { at: 5000, member: "a", handle: "Talon", from: "UP", to: "DOWNED", where: "Idris Vigilant, Crew" });
  t.card(card({ member: "c", status: "UP" }), 1000);
  t.card(card({ member: "c", status: "DOWNED" }), 2000);
  assert.deepEqual(t.events.map((x) => x.member), ["c", "a"]);
  const list = L.alertsOf([card({ member: "b", status: "DEAD" }), card({ member: "a", status: "DOWNED" }), card({ member: "c", status: "DOWNED" }), card({ member: "d", status: "UP" })], t.since);
  assert.deepEqual(list.map((c) => c.member), ["a", "c", "b"], "downed first, newest first, then dead");
});

test("units left out of a layout are offered for placing, nested ones included", () => {
  const { view } = viewAs("Halberd");
  const layout = L.serializeLayout({ objects: [{ id: "o1", kind: "unit", x: 0, y: 0, w: 6, h: 6, bind: "u2" }] });
  const left = L.unplacedUnits(layout, view).map((u) => u.id);
  assert.ok(!left.includes("u1") && !left.includes("u2"), "an ancestor of a placed unit is covered");
  assert.ok(left.includes("u4") && left.includes("u11") && left.includes("u3"));
  const nested = L.serializeLayout({ objects: [{ id: "o1", kind: "unit", x: 0, y: 0, w: 24, h: 6, bind: "u11", children: [{ id: "o2", kind: "unit", x: 0, y: 0, w: 12, h: 3, bind: "u12" }] },
    { id: "o3", kind: "rollup", x: 0, y: 6, w: 4, h: 2, bind: "u4" }] });
  const out = L.unplacedUnits(nested, view).map((u) => u.id);
  assert.ok(!out.includes("u12") && !out.includes("u13") && !out.includes("u11"));
  assert.ok(out.includes("u4") && out.includes("u5"), "a roll-up does not place a unit");
});

test("a fighter is its Pilot: one row naming the ship with its hull, no ship card row of its own", () => {
  const units = [{ id: "w", kind: "wing", name: "Fighters" }, { id: "sq", kind: "squadron", name: "Red", parent: "w" },
    { id: "f", kind: "ship", name: "Arrow 1", parent: "sq", seats: [{ member: "p", role: "pilot" }, { member: "c", role: "copilot" }] },
    { id: "fl", kind: "fleet", name: "Navy" }, { id: "i", kind: "ship", name: "Idris", parent: "fl", seats: [{ member: "p2", role: "pilot" }] }];
  const view = L.viewOf({ admiral: "a", units, unassigned: [] }, [], "a");
  assert.equal(view.fighter(view.byId.get("f")), true);
  assert.equal(view.fighter(view.byId.get("i")), false, "a ship in a fleet keeps its ship card and crew");
  assert.equal(view.pilotOf(view.byId.get("f")), "p");
  const px = L.detailsPx(view);
  assert.equal(px(view.byId.get("i"), 576, "condensed", false) - px(view.byId.get("f"), 576, "condensed", false), 0, "Idris: ship card and Pilot; the fighter: Pilot and copilot");
  const row = L.cardBlock(card(), { seat: "pilot", ship: "Arrow 1", condensed: true });
  assert.match(row, /<small>Pilot, Arrow 1<\/small>/);
  assert.match(row, /<span class="t-ok">81%<\/span>/, "the hull, not the Pilot's health");
  assert.doesNotMatch(L.cardBlock(card(), { seat: "pilot", condensed: true }), /81%/, "a crew row elsewhere shows health");
});

test("each unit kind starts as tall as its own header and rows, a fighter one cell", () => {
  const units = [{ id: "w", kind: "wing", name: "Fighters", lead: ["a"] }, { id: "sq", kind: "squadron", name: "Red", parent: "w", lead: ["a"] },
    { id: "f", kind: "ship", name: "Demo Ace", parent: "sq", seats: [{ member: "a", role: "pilot" }] },
    { id: "f2", kind: "ship", name: "Demo Comet", parent: "sq", seats: [{ member: "b", role: "pilot" }] },
    { id: "fl", kind: "fleet", name: "Navy", lead: ["c"] }, { id: "i", kind: "ship", name: "Idris", parent: "fl", lead: ["d"],
      seats: ["e", "g", "h", "j", "k"].map((m, n) => ({ member: m, role: n ? "crew" : "pilot" })) },
    { id: "g", kind: "ground", name: "Ground", lead: ["l"] }, { id: "q", kind: "squad", name: "Alpha", parent: "g", lead: ["m"], seats: [{ member: "o", role: "soldier" }, { member: "p", role: "soldier" }] }];
  const view = L.viewOf({ admiral: "z", units, unassigned: [] }, [], "z");
  const px = L.detailsPx(view);
  const own = (id, w, holds) => UG.unitMinRows(px(view.byId.get(id), w * 72, "condensed", holds), false, 72);
  assert.equal(own("f", 5, true), 1, "a fighter: its header and its Pilot's row");
  assert.equal(own("sq", 12, true), 1, "a squadron: its header and its lead");
  assert.equal(own("w", 24, true), 1, "a wing: its header and its lead");
  assert.equal(own("fl", 24, true), 1);
  assert.equal(own("g", 24, true), 1);
  assert.equal(own("q", 12, true), 2, "a squad: its lead and two soldiers");
  assert.equal(own("i", 12, true), 4, "a fleet ship: its ship card, captain and five crew");
  assert.equal(UG.naturalRows("f", view, { cols: 5, cell: 72, detailsPx: px, look: "condensed", depth: 2 }), 1);
  assert.equal(UG.naturalRows("sq", view, { cols: 12, cell: 72, detailsPx: px, look: "condensed", depth: 1 }), 2, "a squadron over its fighters side by side");
});
