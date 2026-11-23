// The Live page's model and renderers, with no DOM access so node --test can load it.
// Card renderers adapted from Hardpoint pages/dash.html at 935cad4 (fleetBar, fleetCardInner,
// shipCardInner, admiralInner, unitHtml), re-tokened to the CIC theme. Bar widths are carried as
// data-frac and set by the page through the CSSOM, since the CSP refuses inline style attributes.
(function (root) {
  "use strict";

  const UG = typeof module === "object" && module.exports ? require("./unit-grid.js") : root.UnitGrid;
  const { SCHEMA_VERSION, COLUMNS, MAX_OBJECTS, LABEL_MAX, KINDS } = UG;
  // A sender writes this for a field with no value.
  const NO_VALUE = "\u2014";
  // Hardpoint's stale window (sc-service fleet STALE_AFTER, fleet-proto SHIP_STALE_MS).
  const STALE_MS = 10000;

  const STATUS_TEXT = { UP: "Up", DOWNED: "Downed", DEAD: "Dead", RESPAWNED: "Respawned", OFFLINE: "Offline", UNKNOWN: "No status" };
  // fleet-proto Status::rank: downed (evac), then dead (reinforce), then the rest.
  const STATUS_RANK = { DOWNED: 0, DEAD: 1, RESPAWNED: 2, UP: 3, UNKNOWN: 4, OFFLINE: 5 };
  const ROLE_LABEL = {
    admiral: "Admiral", fleet_commander: "Fleet Commander", wing_commander: "Wing Commander",
    ground_commander: "Ground Commander", squadron_commander: "Squadron Commander",
    squad_commander: "Squad Commander", captain: "Captain", pilot: "Pilot", copilot: "Copilot",
    crew: "Crew", soldier: "Soldier",
  };
  const KIND_LABEL = { fleet: "Fleet", wing: "Wing", ground: "Ground", squadron: "Squadron", ship: "Ship", squad: "Squad" };
  const LEAD_ROLE = { fleet: "fleet_commander", wing: "wing_commander", ground: "ground_commander", squadron: "squadron_commander", ship: "captain", squad: "squad_commander" };
  const TIER_OF_ROLE = {
    admiral: "admiral", fleet_commander: "commander", wing_commander: "commander", ground_commander: "commander",
    captain: "lead", squadron_commander: "lead", squad_commander: "lead",
    pilot: "seat", copilot: "seat", crew: "seat", soldier: "seat",
  };
  const TIERS = ["unassigned", "seat", "lead", "commander", "admiral"];
  // Short labels as on the in-game HUD, so two bars fit side by side.
  const BARS = [["ship.shields", "SHLD", "Shields"], ["ship.hull", "HULL", "Hull"], ["ship.fuel", "H2", "Hydrogen fuel"], ["ship.quantum", "QT", "Quantum fuel"], ["char.health", "HP", "Health"], ["char.oxygen", "O2", "Oxygen"]];
  // fleet-proto FIELDS, in display order, for the detail pane.
  const FIELD_LABEL = [
    ["ship.name", "Ship"], ["ship.class", "Ship class"], ["ship.mode", "Master mode"], ["ship.shields", "Shields"],
    ["ship.hull", "Hull"], ["ship.fuel", "Hydrogen fuel"], ["ship.quantum", "Quantum fuel"], ["ship.cautions", "Cautions"],
    ["ship.weapons", "Weapons ready"], ["ship.aboard", "In a ship"], ["ship.crew_role", "Crew role"], ["ship.seat", "Seat"],
    ["char.health", "Health"], ["char.oxygen", "Oxygen"], ["char.activity", "On foot or seated"],
    ["detail.shield_faces", "Shield faces"], ["detail.power", "Power"], ["detail.speed", "Speed"], ["detail.altitude", "Altitude"],
  ];
  const CARD_FIELDS = FIELD_LABEL.map(([id]) => id).filter((id) => !id.startsWith("detail."));
  const DETAIL_FIELDS = FIELD_LABEL.map(([id]) => id).filter((id) => id.startsWith("detail."));
  const TONES = new Set(["ok", "warn", "bad", "off", "info", "unknown"]);

  const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
  const tone = (f) => (f && TONES.has(f.tone) ? f.tone : "unknown");
  const shown = (f) => Boolean(f) && f.text !== NO_VALUE;
  const statusOf = (card) => (card && STATUS_TEXT[card.status] ? card.status : "UNKNOWN");
  const byStatus = (a, b) => STATUS_RANK[statusOf(a)] - STATUS_RANK[statusOf(b)];
  /** The card as it should draw now: a card older than the stale window is OFFLINE at once. */
  const liveCard = (card, ageMs) => (card && ageMs > STALE_MS && card.status !== "OFFLINE" ? Object.assign({}, card, { status: "OFFLINE" }) : card);
  const tierOf = (role) => TIER_OF_ROLE[role] || "unassigned";
  const atLeast = (tier, min) => TIERS.indexOf(tier) >= TIERS.indexOf(min);

  const ago = (ms) => {
    const s = Math.max(0, Math.floor(ms / 1000));
    return s < 60 ? `${s} s ago` : `${Math.floor(s / 60)} min ago`;
  };

  const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

  /** An instant's date and clock time in `zone` (undefined: the browser's). */
  function localParts(ms, zone, hour12) {
    const p = {};
    const options = {
      day: "numeric", month: "numeric", year: "numeric",
      hour: hour12 ? "numeric" : "2-digit", minute: "2-digit", hourCycle: hour12 ? "h12" : "h23",
    };
    let f;
    try { f = new Intl.DateTimeFormat("en-GB", { ...options, timeZone: zone }); } catch (_) { f = new Intl.DateTimeFormat("en-GB", options); }
    for (const x of f.formatToParts(new Date(ms))) p[x.type] = x.value;
    const time = `${p.hour}:${p.minute}${hour12 ? ` ${(p.dayPeriod || "").toLowerCase()}` : ""}`;
    return { y: Number(p.year), m: Number(p.month), d: Number(p.day), time };
  }

  /** "16:35", "16:35 next day" or "16:35 on 24 Nov": the end as the event page writes it. */
  function endsAbout(startMs, endMs, zone, hour12) {
    const s = localParts(startMs, zone, hour12);
    const e = localParts(endMs, zone, hour12);
    if (e.y === s.y && e.m === s.m && e.d === s.d) return e.time;
    const next = new Date(Date.UTC(s.y, s.m - 1, s.d + 1));
    if (e.y === next.getUTCFullYear() && e.m === next.getUTCMonth() + 1 && e.d === next.getUTCDate()) return `${e.time} next day`;
    return `${e.time} on ${e.d} ${MONTHS[e.m - 1]}`;
  }

  /** "24 Nov, 16:35". */
  function startText(ms, zone, hour12) {
    const p = localParts(ms, zone, hour12);
    return `${p.d} ${MONTHS[p.m - 1]}, ${p.time}`;
  }

  const chip = (st) => `<span class="chip" data-st="${esc(st)}">${esc(STATUS_TEXT[st] || st)}</span>`;
  const roleTag = (role, withLabel) => (ROLE_LABEL[role]
    ? `<span class="role" data-role="${esc(role)}" title="${esc(ROLE_LABEL[role])}"></span>${withLabel ? `<span class="rlabel">${esc(ROLE_LABEL[role])}</span>` : ""}`
    : "");
  const frac = (f) => (typeof f.fraction === "number" ? Math.max(0, Math.min(1, f.fraction)) : 0);
  const meter = (f) => `<span class="fbar t-${tone(f)}"><i data-frac="${frac(f)}"></i></span>`;

  function fieldBar(f, label, title) {
    if (!f) return "";
    return `<span class="l" title="${esc(title || label)}">${esc(label)}</span>${meter(f)}<span class="v t-${tone(f)}">${esc(f.text)}</span>`;
  }

  function facts(f, list) {
    return list.filter(([id]) => shown(f[id]))
      .map(([id, label]) => `<span><small>${esc(label)}</small><b class="t-${tone(f[id])}">${esc(f[id].text)}</b></span>`).join("");
  }

  /** One member's card. `place` is { seat: role id } from the unit tree; `ageMs` is the card's age now. */
  function memberCardInner(card, place, ageMs) {
    place = place || {};
    if (card.source) return shipCardInner(card, ageMs);
    const f = card.fields || {};
    const sharing = card.sharing || {};
    const ship = sharing.ship ? [f["ship.name"], f["ship.mode"]].filter(shown).map((x) => x.text).join(" \u00b7 ") || "Not in a ship" : "No ship status shared";
    const where = shown(f["char.activity"]) ? f["char.activity"] : shown(f["ship.aboard"]) ? f["ship.aboard"] : null;
    const bars = BARS.filter(([id]) => shown(f[id])).map(([id, label, title]) => fieldBar(f[id], label, title)).join("");
    const extra = facts(f, [["ship.cautions", "Cautions"], ["ship.weapons", "Weapons"], ["ship.crew_role", "Crew role"]]);
    const seat = place.seat ? `<span class="tag">${roleTag(place.seat, true)}</span>` : "";
    return `<div class="frow"><span class="who">${esc(card.handle)}</span>${seat}${chip(statusOf(card))}</div>` +
      `<div class="frow"><span class="sub">${esc(ship)}</span>${where ? `<span class="tag">${esc(where.text)}</span>` : ""}</div>` +
      (bars ? `<div class="fbars">${bars}</div>` : "") +
      (extra ? `<div class="ffacts">${extra}</div>` : "") +
      (ageMs === undefined ? "" : `<div class="fage">updated ${esc(ago(ageMs))}</div>`);
  }

  /** A relay-built ship card: the ship's name, where its fields come from, and its bars. */
  function shipCardInner(card, ageMs) {
    const f = card.fields || {};
    const bars = BARS.filter(([id]) => id.startsWith("ship.") && shown(f[id])).map(([id, label, title]) => fieldBar(f[id], label, title)).join("");
    const extra = facts(f, [["ship.cautions", "Cautions"], ["ship.weapons", "Weapons"], ["ship.class", "Class"]]);
    const mode = shown(f["ship.mode"]) ? `<span class="tag">${esc(f["ship.mode"].text)}</span>` : "";
    const kind = card.source ? card.source.kind : "";
    return `<div class="frow"><span class="shiptag">SHIP</span><span class="who">${esc(card.handle)}</span>${mode}</div>` +
      `<div class="frow"><span class="sub src" data-kind="${esc(kind)}">${esc(card.sourceLabel || "")}</span></div>` +
      (bars ? `<div class="fbars">${bars}</div>` : "") +
      (extra ? `<div class="ffacts">${extra}</div>` : "") +
      (ageMs === undefined ? "" : `<div class="fage">updated ${esc(ago(ageMs))}</div>`);
  }

  /** A condensed row: status, handle, seat, health or hull, age. A fighter's Pilot (`place.ship`,
   * the ship's name) stands for the ship: the row names the ship and shows its hull. */
  function condensedInner(card, place, ageMs) {
    place = place || {};
    const f = card.fields || {};
    const ship = card.source;
    const hull = ship || (place.ship && shown(f["ship.hull"]));
    const v = hull ? f["ship.hull"] : f["char.health"];
    const name = ship ? `<span class="shiptag">SHIP</span><b>${esc(card.handle)}</b>` : `<b>${esc(card.handle)}</b>${place.seat ? roleTag(place.seat) : ""}`;
    const role = place.seat ? ROLE_LABEL[place.seat] : "";
    const sub = ship ? card.sourceLabel || "" : place.ship ? `${role}, ${place.ship}` : role;
    const hp = shown(v) ? `<span class="t-${tone(v)}">${esc(v.text)}</span>${meter(v)}` : `<span class="t-unknown">${hull ? "HULL" : "HP"} ${NO_VALUE}</span>`;
    // A ship card has no status of its own; its people carry theirs.
    return `${ship ? '<span class="nochip"></span>' : chip(statusOf(card))}<span class="who"><span class="nm">${name}</span><small>${esc(sub)}</small></span>` +
      `<span class="hp">${hp}</span><span class="age">${ageMs === undefined ? "" : esc(`${Math.floor(ageMs / 1000)} s`)}</span>`;
  }

  /** The card as a block: a card, a condensed row, or a "no card yet" line. `opts.ship` names
   * the fighter a Pilot's card stands for. */
  function cardBlock(card, opts) {
    opts = opts || {};
    const place = { seat: opts.seat, ship: opts.ship };
    const seatAttr = opts.seat ? ` data-seat="${esc(opts.seat)}"` : "";
    if (!card) {
      return `<div class="fnone" data-st="OFFLINE"${seatAttr}><span class="who">${esc(opts.handle || "?")}</span>${opts.seat ? `<span class="tag">${roleTag(opts.seat, true)}</span>` : ""}<span class="why">${esc(opts.connected ? "no card yet" : "not connected yet")}</span></div>`;
    }
    const st = statusOf(card);
    const attrs = `data-member="${esc(card.member)}" data-st="${esc(st)}"${seatAttr}`;
    return opts.condensed
      ? `<div class="arow" ${attrs}>${condensedInner(card, place, opts.ageMs)}</div>`
      : `<div class="fcard" ${attrs}>${memberCardInner(card, place, opts.ageMs)}</div>`;
  }

  const rollText = (r) => (r ? (r.downed ? esc(r.text).replace(/(\d+ downed)/, "<b>$1</b>") : esc(r.text)) : "");

  /** Every field a card carries, labelled, for the detail pane. */
  function detailHtml(card, ageMs) {
    const f = card.fields || {};
    const rows = FIELD_LABEL.filter(([id]) => f[id]).map(([id, label]) => {
      const v = f[id];
      const items = Array.isArray(v.items) && v.items.length
        ? `<ul class="items">${v.items.map((r) => `<li><small>${esc(r.label)}</small><b class="t-${tone(r)}">${esc(r.text)}</b></li>`).join("")}</ul>`
        : "";
      return `<dt>${esc(label)}</dt><dd class="t-${tone(v)}">${esc(v.text)}${items}</dd>`;
    }).join("");
    return `<h3>${card.source ? `<span class="shiptag">SHIP</span>${esc(card.handle)}` : `${esc(card.handle)} ${chip(statusOf(card))}`}</h3>` +
      (card.sourceLabel ? `<p class="muted small">${esc(card.sourceLabel)}</p>` : "") +
      (rows ? `<dl class="facts">${rows}</dl>` : '<p class="muted">No fields shared.</p>') +
      (ageMs === undefined ? "" : `<p class="muted small">Updated ${esc(ago(ageMs))}</p>`);
  }

  // ---------------------------------------------------------------- the view

  /** Lookups over a structure and roster as the relay sends them (already the viewer's view). */
  function viewOf(structure, roster, me) {
    const units = (structure && structure.units) || [];
    const byId = new Map(units.map((u) => [u.id, u]));
    const people = new Map((roster || []).map((r) => [r.member, r]));
    const kids = (id) => units.filter((u) => (u.parent || null) === id);
    const subtree = (id) => {
      const out = [];
      const walk = (u) => { out.push(u); kids(u.id).forEach(walk); };
      if (byId.has(id)) walk(byId.get(id));
      return out;
    };
    const membersUnder = (id) => {
      const seen = new Set();
      for (const u of id ? subtree(id) : units) {
        (u.lead || []).forEach((m) => seen.add(m));
        (u.seats || []).forEach((s) => seen.add(s.member));
      }
      return [...seen];
    };
    const seatOf = new Map();
    for (const u of units) for (const s of u.seats || []) seatOf.set(s.member, { unit: u.id, role: s.role });
    const unitOf = (m) => (seatOf.get(m) || {}).unit || (units.find((u) => (u.lead || []).includes(m)) || {}).id || null;
    // A ship in a squadron is a fighter: its Pilot's card is the ship's, with no ship card of its own.
    const fighter = (u) => Boolean(u) && u.kind === "ship" && Boolean(byId.get(u.parent)) && byId.get(u.parent).kind === "squadron";
    const pilotOf = (u) => ((u && u.seats) || []).filter((x) => x.role === "pilot").map((x) => x.member)[0] || null;
    const mine = people.get(me) || { member: me };
    const role = structure && structure.admiral === me ? "admiral" : mine.role || null;
    return {
      me, role, tier: tierOf(role), myUnit: mine.unit || null,
      units, byId, people, kids, subtree, membersUnder, seatOf, unitOf, fighter, pilotOf,
      handle: (id) => (people.get(id) && people.get(id).handle) || id,
      top: units.filter((u) => !u.parent || !byId.has(u.parent)),
    };
  }

  // What a unit object's parts take in px, measured at 72 px cells with some room to spare: its
  // header, the body's padding, a condensed row (a "no card yet" row is the tallest), a card (one
  // with every bar), a list's or a card grid's padding, the gap between cards and their least
  // width, a hint line, and a nested unit's header when the unit is too deep for a grid. A header
  // and one row come to under a cell, so a fighter starts one cell tall.
  const PX = { head: 26, pad: 4, row: 29, list: 0, card: 180, cards: 4, gap: 5, cardW: 200, sides: 12, hint: 28, kid: 26 };

  /** The people a unit object lists for `u` itself: its ship card (none for a fighter), unseated
   * leads and seats. */
  const ownPeople = (u, view) => {
    const seated = new Set((u.seats || []).map((x) => x.member));
    return (u.kind === "ship" && !view.fighter(u) ? 1 : 0) + (u.lead || []).filter((m) => !seated.has(m)).length + (u.seats || []).length;
  };

  /** How tall the people of `u` are listed `px` wide, as cards or condensed rows. */
  function peoplePx(u, px, cards, view) {
    const n = ownPeople(u, view);
    if (!n) return 0;
    if (!cards) return PX.list + n * PX.row;
    const rows = Math.ceil(n / Math.max(1, Math.floor((px + PX.gap) / (PX.cardW + PX.gap))));
    return PX.cards + rows * PX.card + (rows - 1) * PX.gap;
  }

  /** For unit-grid.js: how tall a unit object's header and own people are, `px` wide with look
   * `look`; one too deep to hold a grid lists its child units in it too. */
  function detailsPx(view) {
    const nested = (u, px, cards) => PX.kid + peoplePx(u, px, cards, view) + view.kids(u.id).reduce((t, k) => t + nested(k, px - 12, cards), 0);
    return (u, px, look, holds) => {
      const inner = px - PX.sides;
      const cards = look !== "condensed";
      const kids = holds ? 0 : view.kids(u.id).reduce((t, k) => t + nested(k, inner - 12, cards), 0);
      const body = peoplePx(u, inner, cards, view) + kids;
      return PX.head + PX.pad + (body || PX.hint);
    };
  }

  /** The starter layout for the viewer's tier, from what they can see, in 72 px cells. Unit
   * objects come without children: each gets its default grid when the layout is used, and is
   * as tall as that grid and its own people take. */
  function starterLayout(view) {
    const cell = UG.DEFAULT_CELL;
    const px = detailsPx(view);
    const objects = [];
    let n = 0;
    const nextId = () => `o${++n}`;
    const add = (kind, x, y, w, h, extra) => {
      const o = Object.assign({ id: nextId(), kind, x, y, w, h }, extra || {});
      objects.push(o);
      return o;
    };
    const unit = (u, x, y, w, look) => add("unit", x, y, w, UG.naturalRows(u.id, view, { cols: w, cell, detailsPx: px, look }), { bind: u.id, look });
    add("header", 0, 0, COLUMNS, 1);
    const led = view.units.find((u) => (u.lead || []).includes(view.me));
    let mine = led || (view.myUnit && view.byId.get(view.myUnit));
    // A fighter is one or two seats: its squadron is the unit worth a board.
    const above = mine && view.byId.get(mine.parent);
    if (mine && mine.kind === "ship" && above && above.kind === "squadron") mine = above;
    const ships = (u) => view.subtree(u.id).filter((s) => s.kind === "ship" && view.byId.get(s.parent) && view.byId.get(s.parent).kind === "fleet");
    switch (view.tier) {
      case "admiral": {
        const tops = view.top;
        const shown = tops.slice(0, 5);
        const rw = Math.max(3, Math.floor(18 / (1 + shown.length)));
        // Three cells: five alert rows fit at 72 px.
        add("rollup", 0, 1, rw, 3, { label: "Event" });
        shown.forEach((u, i) => add("rollup", (i + 1) * rw, 1, rw, 3, { bind: u.id }));
        add("alerts", 18, 1, 6, 3);
        let y = 4;
        for (const u of tops) y += unit(u, 0, y, COLUMNS, "condensed").h;
        add("unassigned", 0, y, 6, 3);
        add("timeline", 6, y, 18, 3);
        break;
      }
      case "commander": {
        // At 72 px a roll-up shows in full in two cells and a ship card in three.
        const kids = mine ? view.kids(mine.id) : [];
        add("rollup", 0, 1, 4, 2, mine ? { bind: mine.id } : {});
        kids.slice(0, 3).forEach((u, i) => add("rollup", 4 + i * 4, 1, 4, 2, { bind: u.id }));
        const fleetShips = mine ? ships(mine) : [];
        fleetShips.slice(0, 3).forEach((s, i) => add("ship", i * 6, 3, 6, 3, { bind: `ship:${s.id}` }));
        if (mine) unit(mine, 0, fleetShips.length ? 6 : 3, 18, "condensed");
        add("alerts", 18, 1, 6, 3, mine ? { bind: mine.id } : {});
        add("unassigned", 18, 4, 6, 3);
        add("timeline", 18, 7, 6, 3);
        break;
      }
      case "lead":
      case "seat": {
        if (!mine) break;
        const lead = view.tier === "lead";
        const ship = mine.kind === "ship" && view.byId.get(mine.parent) && view.byId.get(mine.parent).kind === "fleet";
        unit(mine, 0, 1, 16, "cards");
        let y = 1;
        if (ship) { add("ship", 16, y, 8, 3, { bind: `ship:${mine.id}` }); y += 3; }
        add("rollup", 16, y, 8, 2, { bind: mine.id }); y += 2;
        if (lead) add("alerts", 16, y, 8, 3, { bind: mine.id });
        break;
      }
      default:
        add("member", 0, 1, 4, 3, { bind: view.me });
    }
    return UG.serializeLayout({ cell, objects });
  }

  // ---------------------------------------------------------------- alerts and the timeline

  /** Status changes seen since the page opened, in memory only. */
  function tracker(limit) {
    limit = limit || 200;
    const last = new Map();
    const events = [];
    return {
      events,
      /** Records a card; returns the change, if any. A first card is never a change. */
      card(card, now, where) {
        const st = statusOf(card);
        const prev = last.get(card.member);
        last.set(card.member, { status: st, since: prev && prev.status === st ? prev.since : now });
        if (!prev || prev.status === st) return null;
        const e = { at: now, member: card.member, handle: card.handle, from: prev.status, to: st, where: where || "" };
        events.unshift(e);
        events.length = Math.min(events.length, limit);
        return e;
      },
      move(member, handle, from, to, now) {
        const e = { at: now, member, handle, move: true, from: from || "Unassigned", to: to || "Unassigned" };
        events.unshift(e);
        events.length = Math.min(events.length, limit);
        return e;
      },
      since: (member) => (last.get(member) || {}).since,
    };
  }

  /** Downed and dead cards, downed first, then dead, newest first within each. */
  function alertsOf(cards, since) {
    return cards.filter((c) => c.status === "DOWNED" || c.status === "DEAD")
      .sort((a, b) => byStatus(a, b) || (since(b.member) || 0) - (since(a.member) || 0));
  }

  const api = {
    SCHEMA_VERSION, COLUMNS, MAX_OBJECTS, LABEL_MAX, NO_VALUE, STALE_MS, CARD_FIELDS, DETAIL_FIELDS, liveCard, KINDS, STATUS_TEXT, STATUS_RANK, ROLE_LABEL, KIND_LABEL, LEAD_ROLE, TIERS,
    esc, ago, endsAbout, startText, chip, roleTag, statusOf, byStatus, tierOf, atLeast, rollText,
    fieldBar, memberCardInner, shipCardInner, condensedInner, cardBlock, detailHtml,
    serializeLayout: UG.serializeLayout, layoutProblems: UG.layoutProblems, migrateLayout: UG.migrateLayout, unplacedUnits: UG.unplacedUnits,
    viewOf, starterLayout, detailsPx, tracker, alertsOf,
  };
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.CicLive = api;
})(this);
