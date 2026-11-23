// Development only: a feed driven by a JSON fixture, served by debug builds and tests. It
// stands in for the relay, so it also filters the fixture to what the viewer may see, a rough
// copy of fleet-proto's rules that exists for screenshots and is never the source of truth.
(function (root) {
  "use strict";

  const ROLLUP_LABEL = { fleet: "Crew", ship: "Crew", wing: "Pilots", squadron: "Pilots", ground: "Soldiers", squad: "Soldiers" };
  const COMMANDER = new Set(["fleet_commander", "wing_commander", "ground_commander"]);

  // fleet-proto rollup_as.
  function rollup(label, statuses) {
    const r = { total: 0, up: 0, downed: 0, dead: 0, offline: 0, unknown: 0, text: "" };
    for (const s of statuses) {
      r.total += 1;
      if (s === "UP" || s === "RESPAWNED") r.up += 1;
      else if (s === "DOWNED") r.downed += 1;
      else if (s === "DEAD") r.dead += 1;
      else if (s === "OFFLINE") r.offline += 1;
      else r.unknown += 1;
    }
    if (!r.total) { r.text = "empty"; return r; }
    const parts = [`${r.up}/${r.total}${label ? ` ${label}` : ""} up`];
    for (const [n, what] of [[r.downed, "downed"], [r.dead, "dead"], [r.offline, "offline"], [r.unknown, "no status"]]) if (n) parts.push(`${n} ${what}`);
    r.text = parts.join(", ");
    return r;
  }

  /** The fixture as `me` would receive it: visible units (with their ancestors' names), people and cards. */
  function viewFor(fx, me) {
    const s = fx.structure;
    const byId = new Map(s.units.map((u) => [u.id, u]));
    const kids = (id) => s.units.filter((u) => u.parent === id);
    const subtree = (id) => { const out = new Set(); const walk = (x) => { out.add(x); kids(x).forEach((k) => walk(k.id)); }; walk(id); return out; };
    const entry = fx.roster.find((r) => r.member === me) || { member: me };
    const role = s.admiral === me ? "admiral" : entry.role;
    const mine = entry.unit && byId.get(entry.unit);
    let units = new Set();
    let extra = new Set();
    if (role === "admiral") units = new Set(s.units.map((u) => u.id));
    else if (COMMANDER.has(role) && mine) units = subtree(mine.id);
    else if (mine) {
      const parent = byId.get(mine.parent);
      if (role === "squadron_commander" || (parent && parent.kind === "squadron")) units = subtree(mine.kind === "squadron" ? mine.id : parent.id);
      else units = new Set([mine.id]);
    }
    if (role === "admiral") s.units.filter((u) => !u.parent).forEach((u) => (u.lead || []).forEach((m) => extra.add(m)));
    const shownUnits = new Set(units);
    for (const id of units) { let u = byId.get(id); while (u && u.parent) { shownUnits.add(u.parent); u = byId.get(u.parent); } }
    const people = new Set([me, ...extra]);
    const outUnits = s.units.filter((u) => shownUnits.has(u.id)).map((u) => {
      if (units.has(u.id)) { (u.lead || []).forEach((m) => people.add(m)); u.seats.forEach((x) => people.add(x.member)); return u; }
      return { id: u.id, kind: u.kind, name: u.name, ...(u.parent ? { parent: u.parent } : {}) };
    });
    const seesUnassigned = role === "admiral" || COMMANDER.has(role);
    if (seesUnassigned) s.unassigned.forEach((m) => people.add(m));
    const cardOk = (c) => (c.source ? units.has(c.member.slice(5)) : people.has(c.member) && !(seesUnassigned && s.unassigned.includes(c.member) && c.member !== me));
    return {
      structure: { event: s.event, ...(s.admiral ? { admiral: s.admiral } : {}), units: outUnits, unassigned: seesUnassigned ? s.unassigned : [] },
      roster: fx.roster.filter((r) => people.has(r.member)),
      cards: fx.cards.filter(cardOk),
      units, outUnits,
    };
  }

  function rollupsFor(view, statusOf) {
    const units = view.outUnits.filter((u) => view.units.has(u.id));
    const under = (id) => { const out = []; const walk = (x) => { const u = units.find((v) => v.id === x); if (!u) return; u.seats.forEach((s) => out.push(s.member)); units.filter((k) => k.parent === x).forEach((k) => walk(k.id)); }; walk(id); return out; };
    const out = { units: {} };
    for (const u of units) out.units[u.id] = rollup(ROLLUP_LABEL[u.kind], under(u.id).map(statusOf));
    const all = [...new Set(units.flatMap((u) => u.seats.map((s) => s.member)))];
    out.event = rollup("", all.map(statusOf));
    return out;
  }

  function mockFeed(options) {
    const feed = root.CicFeed.emitter();
    const timers = [];
    feed.start = async () => {
      let fx;
      try {
        fx = options.fixture || (await (await fetch(options.fixtureUrl, { credentials: "same-origin" })).json());
      } catch (_) {
        feed.emit("closed", { reason: "The fixture did not load." });
        return;
      }
      const me = options.as || fx.viewer;
      const view = viewFor(fx, me);
      const latest = new Map(view.cards.map((c) => [c.member, c]));
      const statusOf = (m) => (latest.get(m) ? latest.get(m).status : "OFFLINE");
      const now = Date.now();
      const ev = fx.event;
      const event = { id: ev.id, name: ev.name, state: ev.state, startMs: now + ev.startOffsetMs, endMs: now + ev.startOffsetMs + ev.lengthHours * 3600000 };
      feed.emit("snapshot", {
        event, structure: view.structure, roster: view.roster, rollups: rollupsFor(view, statusOf), cards: view.cards,
        picked: (fx.picked || {})[me] || null,
      });
      // Fresh cards keep coming, as from a sender every half second; stale ones stay stale.
      const fresh = view.cards.filter((c) => c.ageMs < 10000).map((c) => c.member);
      timers.push(setInterval(() => {
        for (const m of fresh) feed.emit("card", { ...latest.get(m), ageMs: 300 });
      }, 1000));
      if (options.still) return;
      for (const step of fx.script || []) {
        timers.push(setTimeout(() => {
          const prev = latest.get(step.member);
          if (!prev) return;
          const card = { ...prev, state: step.state, status: step.state, ageMs: 0, fields: { ...prev.fields, ...(step.fields || {}) } };
          latest.set(card.member, card);
          feed.emit("card", card);
          feed.emit("structure", { rollups: rollupsFor(view, statusOf) });
        }, step.afterMs));
      }
    };
    feed.stop = () => timers.forEach((t) => { clearTimeout(t); clearInterval(t); });
    feed.subscribe = () => {};
    return feed;
  }

  /** Layouts kept in this tab (sessionStorage when it works, so a reload keeps them), in place
   * of the relay's layout routes. */
  function memoryLayouts(store) {
    const key = "cic-mock-layouts";
    let kept = { own: null, eventDefault: null };
    try { kept = JSON.parse(store.getItem(key)) || kept; } catch (_) { /* memory only */ }
    const copy = (x) => (x ? JSON.parse(JSON.stringify(x)) : null);
    const put = (field, layout) => {
      kept[field] = copy(layout);
      try { store.setItem(key, JSON.stringify(kept)); } catch (_) { /* memory only */ }
    };
    return {
      load: async () => ({ own: copy(kept.own), eventDefault: copy(kept.eventDefault) }),
      save: async (layout) => put("own", layout),
      publish: async (layout) => put("eventDefault", layout),
    };
  }

  const api = { rollup, viewFor, rollupsFor, mockFeed, memoryLayouts };
  if (typeof module === "object" && module.exports) module.exports = api;
  else {
    root.CicFeedMock = api;
    root.CicFeed.register("mock", mockFeed);
  }
})(this);
