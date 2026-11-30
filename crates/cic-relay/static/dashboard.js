// The Live page: a gridstack board of objects drawn from the feed (cic-feed.js) with the
// renderers in cic-live.js. Layouts hold ids and positions only and are saved through `layouts`.
// Every unit object is a container: its own people on top, then its own grid of objects
// (unit-grid.js has the layout rules). Cells are square and fixed in px: a narrow window
// scrolls the board, it never rescales it.
(() => {
  "use strict";
  const root = document.getElementById("live");
  if (!root) return;
  // Whatever stops the board, the page says so and offers a reload: it is never left blank.
  function failed(message) {
    const loading = root.querySelector(":scope > p.muted");
    if (loading) loading.remove();
    let el = document.getElementById("livefail");
    if (!el) {
      el = document.createElement("div");
      el.id = "livefail";
      el.className = "flash err livefail";
      el.setAttribute("role", "alert");
      root.prepend(el);
    }
    el.textContent = `${message} `;
    const b = document.createElement("button");
    Object.assign(b, { type: "button", className: "btn small", textContent: "Reload" });
    b.dataset.act = "reload";
    el.appendChild(b);
  }
  const why = (e) => String((e && e.message) || e || "unknown").slice(0, 200);
  // Chromium reports a ResizeObserver that skipped a frame as an error; it is harmless.
  window.addEventListener("error", (e) => { if (!/^ResizeObserver loop/.test(e.message)) failed(`The live board hit an error: ${why(e)}.`); });
  window.addEventListener("unhandledrejection", (e) => failed(`The live board hit an error: ${why(e.reason)}.`));
  root.addEventListener("click", (event) => { if (event.target.closest("[data-act=reload]")) location.reload(); });
  const L = window.CicLive;
  const UG = window.UnitGrid;
  if (!L || !UG || !window.CicFeed || !window.GridStack) {
    failed("The live board could not start: one of its scripts did not load.");
    return;
  }
  const { esc } = L;
  const d = root.dataset;
  root.style.setProperty("--obj-inset", `${UG.OBJECT_INSET_PX}px`);
  const mock = d.feed === "mock" && window.CicFeedMock;

  /** The relay's layout routes: GET /events/{id}/layout gives { own, eventDefault }; PUT it with
   * { layout } (null clears yours); PUT /events/{id}/layout/default publishes. */
  function httpLayouts(url) {
    const post = async (to, layout) => {
      const r = await fetch(to, { method: "PUT", credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ layout }) });
      if (!r.ok) {
        const why = (await r.text().catch(() => "")).trim();
        throw new Error(`Not saved: ${why || r.status}.`.replace(/\.\.$/, "."));
      }
    };
    return {
      async load() {
        try {
          const r = await fetch(url, { credentials: "same-origin" });
          if (r.ok) return await r.json();
        } catch (_) { /* no saved layouts; the starter is used */ }
        return { own: null, eventDefault: null };
      },
      save: (layout) => post(url, layout),
      publish: (layout) => post(`${url}/default`, layout),
    };
  }

  const sessionStore = () => { try { return window.sessionStorage; } catch (_) { return null; } };
  const params = new URLSearchParams(location.search);
  const feed = window.CicFeed.create(d.feed, { event: d.event, fixtureUrl: d.fixture, as: mock ? params.get("as") : null, still: params.has("still") });
  const layouts = mock ? window.CicFeedMock.memoryLayouts(sessionStore()) : httpLayouts(d.layout);
  const tracker = L.tracker();
  const s = { event: null, structure: null, roster: [], rollups: { units: {} }, cards: new Map(), picked: null, view: null, seen: new Set() };
  let me = d.me;
  let saved = null;
  let eventDefault = null;
  let source = "starter";
  let layout = null;
  let editing = false;
  let selected = null;
  let detail = null;
  let board = null;
  // Every grid, parents first: { grid, owner } (owner: the unit object's id, null for the board).
  let grids = [];
  // Object id to { grid, el, content, head, body }.
  const items = new Map();
  let frame = 0;
  // A drag or resize under way (nothing else writes to the grids meanwhile), a fit pass under
  // way, and a rebuild waiting for gridstack to finish a resize.
  let moving = false;
  let fitting = false;
  let rebuildDue = false;
  // When the last drag or resize ended: the click that ends one selects nothing.
  let movedAt = -Infinity;
  let made = 0;
  const newId = () => `o${Date.now().toString(36)}${(made += 1)}`;

  root.innerHTML = `<div class="livebar"><div class="lstate" id="lstate" role="status"></div><div class="ltools" id="ltools"></div></div>` +
    `<div class="livebody"><div class="boardwrap" id="wrap"><div class="grid-stack" id="board"></div></div>` +
    `<aside class="editpane panel" id="edit" hidden><section id="eprops"></section><section id="eadd"></section><section id="eunits"></section><section id="elayout"></section></aside>` +
    `<aside class="sidepane panel" id="pane" hidden></aside></div>`;
  const $ = (id) => document.getElementById(id);

  // ------------------------------------------------------------ data

  const ageOf = (member) => { const e = s.cards.get(member); return e ? e.card.ageMs + (Date.now() - e.at) : undefined; };
  const cardOf = (member) => { const e = s.cards.get(member); return e && L.liveCard(e.card, ageOf(member)); };
  const unitName = (id) => { const u = s.view && s.view.byId.get(id); return u ? u.name : ""; };
  const whereOf = (member) => { const seat = s.view && s.view.seatOf.get(member); return seat ? `${unitName(seat.unit)}, ${L.ROLE_LABEL[seat.role] || seat.role}` : ""; };
  const starter = () => L.starterLayout(s.view);
  const cellOf = () => (layout && layout.cell) || UG.DEFAULT_CELL;
  // A unit above the viewer's own comes without its seats; the relay rolls up only the units in view.
  const full = (u) => Boolean(u && s.rollups.units && s.rollups.units[u.id]);

  function setView() {
    s.view = L.viewOf(s.structure, s.roster, me);
    s.view.units.forEach((u) => s.seen.add(u.id));
  }

  /** Notes members whose unit changed between two views on the timeline. */
  function noteMoves(before) {
    const now = Date.now();
    for (const r of s.roster) {
      const a = before.seatOf.get(r.member);
      const b = s.view.seatOf.get(r.member);
      if ((a && a.unit) !== (b && b.unit)) tracker.move(r.member, r.handle, a && before.byId.get(a.unit) && before.byId.get(a.unit).name, b && unitName(b.unit), now);
    }
  }

  // A structure change arrives as a fresh snapshot: everything is replaced.
  feed.onSnapshot(async (snap) => {
    const first = !s.structure;
    const before = s.view;
    Object.assign(s, { event: snap.event, structure: snap.structure, roster: snap.roster || [], rollups: snap.rollups || { units: {} }, picked: snap.picked || null });
    if (mock) me = params.get("as") || snap.structure.admiral || me;
    const now = Date.now();
    s.cards = new Map((snap.cards || []).map((c) => [c.member, { card: c, at: now }]));
    for (const c of snap.cards || []) tracker.card(L.liveCard(c, c.ageMs), now);
    setView();
    if (first) {
      const got = await layouts.load();
      saved = got.own;
      eventDefault = got.eventDefault;
      useLayout(saved ? "own" : eventDefault ? "default" : "starter");
      return;
    }
    if (before) noteMoves(before);
    if (source === "starter" && !editing) useLayout("starter");
    else redraw();
  });

  feed.onStructure((part) => {
    const before = s.view;
    if (part.structure) s.structure = part.structure;
    if (part.roster) s.roster = part.roster;
    if (part.rollups) s.rollups = part.rollups;
    setView();
    if (part.structure && before) {
      noteMoves(before);
      if (source === "starter" && !editing) { useLayout("starter"); return; }
    }
    redraw();
  });

  feed.onCard((card) => {
    const now = Date.now();
    s.cards.set(card.member, { card, at: now });
    tracker.card(cardOf(card.member), now, whereOf(card.member));
    redraw();
  });

  // The feed does not come back by itself: the reason stays until the page is reloaded.
  let closed = "";
  feed.onClosed(({ reason }) => {
    feed.stop();
    closed = reason || "The live feed ended.";
    drawBar();
    checkBuild();
  });

  // After a deploy the relay runs another build: offer a reload rather than run old scripts.
  let newer = false;
  async function checkBuild() {
    if (newer || !d.build) return;
    try {
      const r = await fetch("/version", { cache: "no-store", credentials: "same-origin" });
      const id = r.ok ? (await r.text()).trim() : "";
      if (id && id !== d.build) { newer = true; redraw(); }
    } catch (_) { /* the relay is restarting: asked again later */ }
  }
  setInterval(checkBuild, 60000);
  checkBuild();

  // ------------------------------------------------------------ objects

  const notInView = (what) => `<p class="hint">${esc(what)}</p>`;

  /** A unit's header: kind, name, leads and roll-up; a fighter's shows its Pilot's status, the
   * ship's, in place of a roll-up of one. */
  function unitHead(u) {
    const lead = (u.lead || []).map((m) => esc(s.view.handle(m))).join(", ");
    const roll = rollHtml(u);
    return `<div class="funit-h"><span class="kind">${esc(L.KIND_LABEL[u.kind] || u.kind)}</span><span class="name">${esc(u.name)}</span>` +
      (lead ? `<small class="lead">${L.roleTag(L.LEAD_ROLE[u.kind], true)} ${lead}</small>` : "") + roll + "</div>";
  }

  /** A unit's roll-up for its header; a fighter's is its Pilot's status, the ship's. */
  function rollHtml(u) {
    const pilot = s.view.fighter(u) && full(u) ? cardOf(s.view.pilotOf(u)) : null;
    if (pilot) return `<span class="roll">${L.chip(L.statusOf(pilot))}</span>`;
    const r = s.rollups.units[u.id];
    return r ? `<span class="roll">${L.rollText(r)}</span>` : "";
  }

  /** A unit's own people: its ship card, its leads and its seats, less those in `skip`. A
   * fighter has no ship card: its Pilot's card stands for the ship. */
  function ownPeople(u, condensed, skip) {
    const blocks = [];
    const fighter = s.view.fighter(u);
    const shipCard = fighter ? null : cardOf(`ship:${u.id}`);
    if (shipCard && !skip.has(shipCard.member)) blocks.push(L.cardBlock(shipCard, { condensed, ageMs: ageOf(shipCard.member) }));
    const seated = new Set((u.seats || []).map((x) => x.member));
    for (const m of u.lead || []) if (!seated.has(m) && !skip.has(m)) blocks.push(person(m, L.LEAD_ROLE[u.kind], condensed));
    for (const seat of u.seats || []) if (!skip.has(seat.member)) blocks.push(person(seat.member, seat.role, condensed, fighter && seat.role === "pilot" ? u.name : undefined));
    return blocks.join("");
  }

  /** A unit as an auto list, for a unit too deep to hold a grid of its own. */
  function unitBlock(u, condensed) {
    const head = unitHead(u);
    if (!full(u)) return `<section class="funit" data-kind="${esc(u.kind)}">${head}</section>`;
    const kids = s.view.kids(u.id).map((k) => unitBlock(k, condensed)).join("");
    const inner = ownPeople(u, condensed, new Set());
    return `<section class="funit" data-kind="${esc(u.kind)}">${head}` +
      (inner ? `<div class="${condensed ? "alist" : "fcards"}">${inner}</div>` : "") +
      (kids ? `<div class="fkids">${kids}</div>` : "") + "</section>";
  }

  /** The top section of a unit object: the unit's own people, less anyone placed as a card in
   * its grid. A unit above the viewer's own shows its leads by name only. */
  function unitTop(o, u, depth) {
    const condensed = o.look === "condensed";
    if (!full(u)) {
      const lead = (u.lead || []).map((m) => esc(s.view.handle(m))).join(", ");
      return lead ? `<p class="leadline">${L.roleTag(L.LEAD_ROLE[u.kind], true)} ${lead}</p>` : "";
    }
    const placed = new Set((o.children || []).filter((c) => c.kind === "member" || c.kind === "ship").map((c) => c.bind));
    const inner = ownPeople(u, condensed, placed);
    const kids = !UG.mayHold(o, depth) ? s.view.kids(u.id).map((k) => unitBlock(k, condensed)).join("") : "";
    if (!inner && !kids) return UG.isContainer(o) ? "" : '<p class="hint">Nobody here yet</p>';
    return (inner ? `<div class="${condensed ? "alist" : "fcards"}">${inner}</div>` : "") + (kids ? `<div class="fkids">${kids}</div>` : "");
  }

  function person(member, seat, condensed, ship) {
    const r = s.view.people.get(member) || {};
    return L.cardBlock(cardOf(member), { seat, ship, condensed, ageMs: ageOf(member), handle: r.handle || member, connected: r.connected });
  }

  function rollupBlock(o) {
    const u = o.bind ? s.view.byId.get(o.bind) : null;
    const r = o.bind ? s.rollups.units[o.bind] : s.rollups.event;
    if (o.bind && !u) return notInView(s.seen.has(o.bind) ? "Unit removed" : "Not in your view");
    if (o.bind && !full(u)) return notInView("Not in your view");
    if (!r) return notInView("No roll-up yet");
    const parts = [[r.downed, "downed", "bad"], [r.dead, "dead", "dead"], [r.offline, "offline", "off"], [r.unknown, "no status", "off"]]
      .filter(([n]) => n).map(([n, what, t]) => `<span class="rp-${t}">${what === "downed" ? `<b>${n} ${what}</b>` : `${n} ${what}`}</span>`).join("");
    return `<div class="rbig"><b>${r.up}</b><span>/${r.total} up</span></div><div class="rparts">${parts || '<span class="rp-ok">all up</span>'}</div>`;
  }

  function alertsBlock(o) {
    const v = s.view;
    if (o.bind && !v.byId.get(o.bind)) return notInView(s.seen.has(o.bind) ? "Unit removed" : "Not in your view");
    const within = o.bind ? new Set(v.membersUnder(o.bind)) : null;
    const cards = [...s.cards.keys()].map(cardOf).filter((c) => !c.source && (!within || within.has(c.member)));
    const list = L.alertsOf(cards, tracker.since);
    if (!list.length) return '<p class="hint ok">No one downed or dead.</p>';
    return `<ul class="alerts">${list.map((c) => {
      const since = tracker.since(c.member);
      return `<li data-st="${esc(c.status)}" data-member="${esc(c.member)}">${L.chip(c.status)}<span class="who"><b>${esc(c.handle)}</b><small>${esc(whereOf(c.member) || "")}</small></span><span class="age">${since ? esc(L.ago(Date.now() - since)) : ""}</span></li>`;
    }).join("")}</ul>`;
  }

  function unassignedBlock() {
    if (!L.atLeast(s.view.tier, "commander")) return notInView("Shown to commanders and the admiral");
    const list = (s.structure.unassigned || []).map((m) => s.view.people.get(m) || { member: m, handle: m });
    if (!list.length) return '<p class="hint">Everyone is placed.</p>';
    return `<ul class="names">${list.map((p) => `<li><span class="who">${esc(p.handle)}</span><span class="why" data-on="${p.connected ? 1 : 0}">${p.connected ? "connected" : "not connected"}</span></li>`).join("")}</ul>`;
  }

  const clock = (ms) => new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });

  function timelineBlock() {
    if (!tracker.events.length) return '<p class="hint">Status changes and moves since this page opened show here.</p>';
    return `<ol class="timeline">${tracker.events.map((e) => (e.move
      ? `<li><time>${esc(clock(e.at))}</time><b>${esc(e.handle)}</b><span>moved from ${esc(e.from)} to ${esc(e.to)}</span></li>`
      : `<li data-st="${esc(e.to)}"><time>${esc(clock(e.at))}</time><b>${esc(e.handle)}</b><span>${esc(L.STATUS_TEXT[e.from])} to </span>${L.chip(e.to)}<small>${esc(e.where)}</small></li>`)).join("")}</ol>`;
  }

  function left(ev) {
    if (ev.alwaysOn) return "always on";
    const now = Date.now();
    if (now < ev.startMs) return `starts in ${dur(ev.startMs - now)}`;
    if (now < ev.endMs) return `${dur(ev.endMs - now)} left`;
    return "ended";
  }
  const dur = (ms) => { const m = Math.round(ms / 60000); return m >= 60 ? `${Math.floor(m / 60)} h ${m % 60} min` : `${m} min`; };

  function headerBlock() {
    const ev = s.event;
    const on = s.roster.filter((r) => r.connected).length;
    const html = document.documentElement.dataset;
    const zone = html.tz && html.tz !== "auto" ? html.tz : undefined;
    const h12 = html.clock === "12";
    const hours = Math.round((ev.endMs - ev.startMs) / 360000) / 10;
    const when = ev.alwaysOn
      ? `Open since ${L.startText(ev.startMs, zone, h12)}`
      : `${L.startText(ev.startMs, zone, h12)}, ${hours} h, ends about ${L.endsAbout(ev.startMs, ev.endMs, zone, h12)}`;
    const as = s.view.role ? L.ROLE_LABEL[s.view.role] : "Unassigned";
    return `<div class="evhead"><b class="evname">${esc(ev.name)}</b><span class="badge ${esc(ev.state)}">${esc(ev.state)}</span>` +
      `<span>${esc(when)}</span><span class="left">${esc(left(ev))}</span>` +
      `<span>${on} of ${s.roster.length} connected</span><span class="as">Your view: ${esc(as)}</span></div>`;
  }

  function memberBlock(o) {
    const c = cardOf(o.bind);
    const waiting = o.bind === me && s.view.tier === "unassigned"
      ? `<p class="waiting">Waiting to be placed${s.picked && unitName(s.picked) ? `; you picked ${esc(unitName(s.picked))}` : s.picked ? "; you picked a unit" : ""}.</p>` : "";
    if (c) return waiting + L.cardBlock(c, { condensed: o.look === "compact", ageMs: ageOf(o.bind), seat: (s.view.seatOf.get(o.bind) || {}).role });
    const r = s.view.people.get(o.bind);
    return waiting + (r ? L.cardBlock(null, { handle: r.handle, connected: r.connected }) : notInView("Not in your view"));
  }

  function shipBlock(o) {
    const c = cardOf(o.bind);
    if (c) return L.cardBlock(c, { condensed: o.look === "compact", ageMs: ageOf(o.bind) });
    const id = String(o.bind || "").replace(/^ship:/, "");
    return notInView(full(s.view.byId.get(id)) ? "No ship card yet" : s.seen.has(id) ? "Unit removed" : "Not in your view");
  }

  function objectTitle(o) {
    if (!o) return "Board";
    if (o.label) return o.label;
    const k = L.KINDS[o.kind].label;
    if (o.kind === "unit" || o.kind === "rollup" || o.kind === "alerts") return o.bind ? unitName(o.bind) || k : o.kind === "unit" ? k : `${k}: event`;
    if (o.kind === "member") return (s.view.people.get(o.bind) || {}).handle || k;
    if (o.kind === "ship") return unitName(String(o.bind || "").replace(/^ship:/, "")) || k;
    return k;
  }

  /** Whether `o` is bound to something outside the unit whose grid it sits in. */
  function outsideItsUnit(o, parent) {
    const v = s.view;
    if (!parent || !parent.bind || !o.bind || !v.byId.has(parent.bind)) return false;
    const under = new Set(v.subtree(parent.bind).map((u) => u.id));
    if (o.kind === "member") return v.people.has(o.bind) && !v.membersUnder(parent.bind).includes(o.bind);
    const id = o.bind.replace(/^ship:/, "");
    return v.byId.has(id) && !under.has(id);
  }

  function objectBody(o, depth, parent) {
    if (outsideItsUnit(o, parent)) return notInView("Not in this unit");
    switch (o.kind) {
      case "header": return headerBlock();
      case "unit": {
        const u = s.view.byId.get(o.bind);
        if (!u) return notInView(s.seen.has(o.bind) ? "Unit removed" : "Not in your view");
        return unitTop(o, u, depth);
      }
      case "member": return memberBlock(o);
      case "ship": return shipBlock(o);
      case "rollup": return rollupBlock(o);
      case "alerts": return alertsBlock(o);
      case "unassigned": return unassignedBlock();
      case "timeline": return timelineBlock();
      default: return "";
    }
  }

  function headHtml(o) {
    const fresh = o.isNew ? '<span class="newtag">New</span>' : "";
    if (o.kind !== "unit") return `<span class="ot">${esc(objectTitle(o))}</span>${fresh}<span class="ok">${esc(L.KINDS[o.kind].label)}</span>`;
    const u = s.view.byId.get(o.bind);
    return `<span class="ot">${esc(objectTitle(o))}</span>${fresh}${u ? rollHtml(u) : ""}<span class="ok">${esc(u ? L.KIND_LABEL[u.kind] || u.kind : "Unit")}</span>`;
  }

  function drawObject(o, depth, parent) {
    const it = items.get(o.id);
    if (!it) return;
    if (depth === undefined) { const at = UG.find(layout.objects, o.id); depth = at.depth; parent = at.parent; }
    if (it.head) setHtml(it.head, headHtml(o));
    const body = objectBody(o, depth, parent);
    setHtml(it.body, body);
    it.body.hidden = o.kind === "unit" && !body;
    it.content.dataset.kind = o.kind;
    const u = o.kind === "unit" && s.view.byId.get(o.bind);
    if (u) it.content.dataset.unit = u.kind;
    if (o.kind === "unit") it.content.dataset.tier = String(UG.titleTier(depth, u, s.view));
    it.content.dataset.align = UG.titleAlign(o, depth);
    it.content.classList.toggle("sel", editing && selected === o.id);
    // Only the selected object resizes, so a unit's handle never covers one inside it. The
    // attribute goes too: gridstack reads it again when a unit around the object is resized.
    const resizable = editing && selected === o.id;
    const node = it.el.gridstackNode;
    if (editing && node && !node.noResize !== resizable) {
      if (resizable) it.el.removeAttribute("gs-no-resize"); else it.el.setAttribute("gs-no-resize", "true");
      it.grid.resizable(it.el, resizable);
    }
    for (const i of it.body.querySelectorAll("[data-frac]")) i.style.width = `${Number(i.dataset.frac) * 100}%`;
  }

  // ------------------------------------------------------------ the board

  // Containers drag by their header bar, so a press inside a sub-grid moves the child only.
  // No column breakpoints: the cells keep their size and a narrow window scrolls the board.
  const gridOpts = (column) => ({ column, cellHeight: cellOf(), margin: UG.OBJECT_INSET_PX, float: true, animate: false, staticGrid: !editing, alwaysShowResizeHandle: true, handle: ".oh", acceptWidgets: false });

  function teardown() {
    for (const g of grids.slice(1).reverse()) g.grid.destroy(false);
    grids = grids.slice(0, 1);
    items.clear();
    board.removeAll(true);
  }

  /** Gives unit objects with no grid their default one, each child unit as tall as it takes to
   * show in full, and fits everything inside its grid. */
  function fill() {
    UG.fillDefaults(layout.objects, s.view, { nextId: newId, cell: cellOf(), detailsPx: L.detailsPx(s.view) });
    UG.clampTo(layout.objects, L.COLUMNS);
  }

  function buildGrid() {
    fill();
    if (!board) {
      board = window.GridStack.init(gridOpts(L.COLUMNS), $("board"));
      grids = [{ grid: board, owner: null }];
      // Gridstack reports a drag or resize inside a unit's grid here too: the grid it sat in is edited.
      trackMoves(board, (event, el) => { if (el && el.gridstackNode) UG.touchParent(layout.objects, el.gridstackNode.id); fit(); }, (event, el) => { if (el && el.gridstackNode) UG.touchParent(layout.objects, el.gridstackNode.id); resized(event, el); });
      board.on("change", fit);
    }
    teardown();
    board.cellHeight(cellOf());
    $("board").style.width = `${L.COLUMNS * cellOf()}px`;
    board.batchUpdate();
    for (const w of UG.toGridstack(layout.objects)) addItem(board, w, null, 0);
    board.batchUpdate(false);
    for (const g of grids) g.grid.setStatic(!editing);
    // Settled first: a fit before it would grow units to their children's estimated heights and
    // push what sits below them down, to stay there once the children settle.
    if (!settle()) fit();
  }

  /** Units sized by default take exactly the rows they are drawn in (unit-grid.js settleRows):
   * one pass after a build, which builds once more only when something moved. Returns whether
   * it built again. */
  let settling = false;
  function settle() {
    if (settling) return false;
    syncPositions();
    const own = (o) => { const it = items.get(o.id); return it ? (it.head ? it.head.offsetHeight : 0) + it.body.offsetHeight : null; };
    if (!UG.settleRows(layout.objects, own, cellOf(), source === "starter" && !editing)) return false;
    settling = true;
    try { buildGrid(); } finally { settling = false; }
    return true;
  }

  /** Adds an object from its gridstack options (`w`), and its sub-grid when it holds objects. */
  function addItem(grid, w, parent, depth) {
    const o = UG.find(layout.objects, w.id).object;
    delete o.place;
    const el = document.createElement("div");
    el.className = "grid-stack-item";
    const content = document.createElement("div");
    content.className = "grid-stack-item-content obj";
    // A unit's parts sit in one box: its header and people in full, then its grid, which scrolls.
    const box = o.kind === "unit" ? document.createElement("div") : content;
    if (box !== content) { box.className = "fitbox"; content.appendChild(box); content.classList.add("unitobj"); content.dataset.depth = String(depth); }
    const part = (tag, cls) => { const x = document.createElement(tag); x.className = cls; box.appendChild(x); return x; };
    const head = o.kind === "header" ? null : part("header", "oh");
    const body = part("div", "ob");
    el.appendChild(content);
    grid.el.appendChild(el);
    const { subGridOpts, ...opts } = w;
    grid.makeWidget(el, Object.assign(opts, { noResize: !(editing && selected === o.id) }));
    items.set(o.id, { grid, el, content, head, body });
    if (subGridOpts) {
      content.classList.add("box");
      const host = document.createElement("div");
      host.className = "grid-stack sub";
      part("div", "subwrap").appendChild(host);
      host.style.width = "100%";
      const sub = window.GridStack.init(gridOpts(o.w), host);
      el.gridstackNode.subGrid = sub;
      sub.parentGridNode = el.gridstackNode;
      grids.push({ grid: sub, owner: o.id });
      sub.batchUpdate();
      for (const c of subGridOpts.children) addItem(sub, c, o, depth + 1);
      sub.batchUpdate(false);
      trackMoves(sub, () => { UG.touch(layout.objects, o.id); fit(); }, (event, child) => { UG.touch(layout.objects, o.id); resized(event, child); });
      sub.on("change", fit);
    }
    drawObject(o, depth, parent);
  }

  /** Marks a drag or resize under way on `grid`, then calls `dragStop` or `resizeStop` when it
   * ends. Gridstack keeps one handler per drag or resize event, so they all go through here. */
  function trackMoves(grid, dragStop, resizeStop) {
    grid.on("dragstart resizestart", () => { moving = true; });
    grid.on("dragstop", (event, el) => { moving = false; movedAt = performance.now(); dragStop(event, el); });
    grid.on("resizestop", (event, el) => { moving = false; movedAt = performance.now(); resizeStop(event, el); });
  }

  /** After a resize: a unit that holds objects gets a grid as wide as it is now. The rebuild
   * waits for gridstack to finish its own resize stop: rebuilding inside it tore the item out
   * from under gridstack, which threw and left its resize handle following the pointer. */
  function resized(event, el) {
    const n = el && el.gridstackNode;
    const at = n && UG.find(layout.objects, n.id);
    // Sized by hand: it keeps its height when what it holds shrinks (fit).
    if (at && at.object.kind === "unit") at.object.sized = true;
    if (at && UG.isContainer(at.object) && n.w !== at.object.w) {
      if (!rebuildDue) {
        rebuildDue = true;
        setTimeout(() => { rebuildDue = false; if (editing) rebuild(() => {}); });
      }
      return;
    }
    relayout(el);
  }

  // Chromium can leave an item's header with no box after a resize inside a sub-grid; laying
  // the item out again brings it back.
  function relayout(el) {
    const c = el && el.querySelector(":scope > .obj");
    if (c) { c.style.display = "none"; void c.offsetHeight; c.style.display = ""; }
    // Gridstack reports the stop before it settles the node's new size: fit again once it has,
    // so the units around it follow at once.
    fit();
    setTimeout(fit);
  }

  /** Keeps each unit at least as tall as its header and people and, when it holds objects, the
   * rows down to its lowest child (a strip of its grid when empty). Innermost first, so a child's
   * new size reaches the units around it. A unit that fitted its content follows it both ways;
   * one sized by hand (or saved taller) keeps its size. */
  function fit() {
    // A fit's own grid updates raise "change", which calls fit again: those passes are skipped.
    if (moving || fitting) return;
    fitting = true;
    try { fitNow(); } finally { fitting = false; }
  }
  function fitNow() {
    const cell = cellOf();
    const visit = (list) => {
      for (const o of list) {
        if (Array.isArray(o.children)) visit(o.children);
        const it = items.get(o.id);
        const n = it && o.kind === "unit" && it.el.gridstackNode;
        if (!n) continue;
        const own = (it.head ? it.head.offsetHeight : 0) + it.body.offsetHeight;
        const kids = n.subGrid ? n.subGrid.engine.nodes : [];
        const min = kids.length ? UG.unitMinRows(own, false, cell) + Math.max(...kids.map((k) => k.y + k.h)) : UG.unitMinRows(own, UG.isContainer(o), cell);
        const h = !o.sized && n.h === o.fitMin ? min : Math.max(n.h, min);
        if (n.minH !== min || n.h !== h) it.grid.update(it.el, { minH: min, h });
        // On the object, not the item: it outlasts a rebuild.
        o.fitMin = min;
      }
    };
    visit(layout.objects);
  }

  /** Where gridstack has each object now, from live grids only: a grid or node torn down by a
   * rebuild has no say, so what is saved is the layout's own record for anything not on show. */
  const positions = () => {
    const at = new Map();
    for (const g of grids) {
      if (!g.grid.engine || !g.grid.el || !g.grid.el.isConnected) continue;
      for (const n of g.grid.engine.nodes) if (n.el && n.el.isConnected) at.set(n.id, n);
    }
    return at;
  };

  /** Takes positions from the grids into the layout, keeping marks such as `isNew`. */
  function syncPositions() {
    layout.objects = UG.withPositions(layout.objects, positions());
  }

  /** The layout as saved: new units dropped, or kept with their mark dropped when `keepNew`. */
  function current(keepNew) {
    return L.serializeLayout({ cell: cellOf(), objects: UG.settleNew(UG.withPositions(layout.objects, positions()), keepNew) });
  }

  /** Adds child units that have no object to the grids of their units. */
  function appendNew() {
    let added = 0;
    const cell = cellOf();
    const detailsPx = L.detailsPx(s.view);
    UG.walk(layout.objects, (o, depth) => {
      if (!UG.mayHold(o, depth)) return;
      const rows = (u, w) => UG.naturalRows(u.id, s.view, { cols: w, cell, detailsPx, look: o.look, depth: depth + 1 });
      added += UG.autoAppend(o, layout, s.view, newId, rows).length;
    });
    return added;
  }

  /** Works on `chosen` (a saved layout, or the starter when null). */
  function load(chosen) {
    layout = L.serializeLayout(L.migrateLayout(chosen) || starter());
    fill();
    appendNew();
    buildGrid();
  }

  /** Shows a saved layout, or the starter with a notice when that layout cannot be shown. */
  function useLayout(from) {
    source = from;
    try {
      load(from === "own" ? saved : from === "default" ? eventDefault : null);
    } catch (e) {
      if (from === "starter") throw e;
      console.error(e);
      note = `${from === "own" ? "Your layout" : "The event default"} could not be shown (${why(e)}); showing the starter.`;
      source = "starter";
      load(null);
    }
    redraw();
  }

  /** Rebuilds the grids after a change to which objects sit where. */
  function rebuild(change) {
    syncPositions();
    change();
    buildGrid();
    redraw();
  }

  // A press that spans a redraw would lose its click, so redraws wait for the pointer.
  let pressed = false;
  root.addEventListener("pointerdown", () => { pressed = true; });
  const release = () => setTimeout(() => { pressed = false; redraw(); }, 0);
  document.addEventListener("pointerup", release);
  document.addEventListener("pointercancel", release);

  const drawn = new WeakMap();
  const setHtml = (el, html) => { if (drawn.get(el) !== html) { drawn.set(el, html); el.innerHTML = html; } };

  function redraw() {
    if (frame) return;
    frame = requestAnimationFrame(() => {
      frame = 0;
      if (!layout || !s.view || pressed) return;
      if (appendNew()) { syncPositions(); buildGrid(); }
      UG.walk(layout.objects, drawObject);
      fit();
      drawBar();
      drawEdit();
      drawPane();
      place();
      subscribe();
    });
  }

  // ------------------------------------------------------------ toolbar, the edit pane and the detail pane

  let note = "";
  const button = (act, label, extra) => `<button type="button" class="btn small${extra && extra.cls ? ` ${extra.cls}` : ""}" data-act="${act}"${extra && extra.off ? " disabled" : ""}>${esc(label)}</button>`;
  const mayPublish = () => s.view.tier === "admiral" || d.admin === "1";
  const unplaced = () => L.unplacedUnits(layout, s.view).filter((u) => full(u) && !u.parent);

  function drawBar() {
    const fresh = newer ? '<span class="lnote">A new version of CIC is available.</span>' : "";
    const reload = newer ? button("reload", "Reload", { cls: "primary" }) : "";
    if (closed) {
      setHtml($("lstate"), `<span class="flash err">${esc(closed)}</span>${fresh}`);
      setHtml($("ltools"), reload);
      return;
    }
    const from = { own: "your layout", default: "the event default", starter: `the starter for ${s.view.role ? L.ROLE_LABEL[s.view.role] : "Unassigned"}` }[source];
    const left = editing ? [] : unplaced();
    const off = left.length ? `Not on the board: ${left.map((u) => u.name).join(", ")}. Edit to place them.` : "";
    setHtml($("lstate"), `<span class="lfrom">${editing ? "Editing" : "Showing"} ${esc(from)}</span>${fresh}${note ? `<span class="lnote">${esc(note)}</span>` : ""}${off ? `<span class="lnote">${esc(off)}</span>` : ""}`);
    setHtml($("ltools"), reload + (editing ? button("cancel", "Cancel") + button("done", "Done", { cls: "primary" }) : button("edit", "Edit", { cls: "primary edit" })));
  }

  function bindOptions(o, parent) {
    const k = L.KINDS[o.kind];
    const v = s.view;
    const inside = parent && parent.bind && v.byId.has(parent.bind);
    const units = inside ? v.subtree(parent.bind).filter((u) => u.id !== parent.bind || o.kind !== "unit") : v.units;
    const members = inside ? new Set(v.membersUnder(parent.bind)) : null;
    const opts = [];
    if (k.binds.includes("")) opts.push(["", "Whole event"]);
    if (k.binds.includes("unit")) for (const u of units.filter(full)) opts.push([u.id, `${L.KIND_LABEL[u.kind]}: ${u.name}`]);
    if (k.binds.includes("member")) for (const r of s.roster.filter((x) => !members || members.has(x.member))) opts.push([r.member, r.handle || r.member]);
    if (k.binds.includes("ship")) for (const u of units.filter((x) => x.kind === "ship" && full(x))) opts.push([`ship:${u.id}`, u.name]);
    if (o.bind && !opts.some(([x]) => x === o.bind)) opts.push([o.bind, "Not in your view"]);
    return opts;
  }

  /** Board > Strike Wing > Viper Squadron: an object and the units around it. */
  function crumbs(id) {
    const path = [];
    for (let at = UG.find(layout.objects, id); at; at = at.parent && UG.find(layout.objects, at.parent.id)) path.unshift(objectTitle(at.object));
    return ["Board", ...path].map(esc).join(' <span class="sep">&gt;</span> ');
  }

  const num = (key, label, v, max, min) => `<label class="num">${label}<input type="number" data-pos="${key}" min="${min}" max="${max}" value="${v}"></label>`;

  function drawProps() {
    const pane = $("eprops");
    const at = selected && UG.find(layout.objects, selected);
    if (!at) {
      pane.dataset.for = "";
      setHtml(pane, '<h2>Selected</h2><p class="hint">Click an object\'s header to select it. Select a unit to add objects to its grid.</p>');
      return;
    }
    const o = at.object;
    // Redrawn every second: never under the viewer's typing.
    if (pane.dataset.for === o.id && pane.contains(document.activeElement)) return;
    pane.dataset.for = o.id;
    const k = L.KINDS[o.kind];
    const binds = bindOptions(o, at.parent);
    const n = positions().get(o.id) || o;
    const cols = at.parent ? at.parent.w : L.COLUMNS;
    const mayPutBack = Boolean(UG.putBack(layout, o.id, s.view));
    const mayReset = UG.hasGrid(o) && !UG.untouched(o);
    setHtml(pane, `<h2>Selected</h2><p class="crumb small">${crumbs(o.id)}</p><h3>${esc(k.label)}</h3>` +
      (binds.length > 1 || (binds.length && binds[0][0]) ? `<label>Shows<select data-set="bind">${binds.map(([v, t]) => `<option value="${esc(v)}"${(o.bind || "") === v ? " selected" : ""}>${esc(t)}</option>`).join("")}</select></label>` : "") +
      (k.looks ? `<label>Look<select data-set="look">${k.looks.map((v) => `<option value="${v}"${(o.look || k.looks[0]) === v ? " selected" : ""}>${v}</option>`).join("")}</select></label>` : "") +
      `<label>Label<input data-set="label" maxlength="${L.LABEL_MAX}" value="${esc(o.label || "")}" placeholder="${esc(objectTitle({ ...o, label: "" }))}"></label>` +
      (o.kind === "header" ? "" : `<label>Title<select data-set="align">${[["center", "Centered"], ["left", "Left"]].map(([v, t]) => `<option value="${v}"${UG.titleAlign(o, at.depth) === v ? " selected" : ""}>${t}</option>`).join("")}</select></label>`) +
      `<div class="pos">${num("x", "x", n.x, cols - 1, 0)}${num("y", "y", n.y, 999, 0)}${num("w", "w", n.w, cols, n.minW || 1)}${num("h", "h", n.h, 99, n.minH || 1)}</div>` +
      `<div class="row">${button("narrower", "Narrower")}${button("wider", "Wider")}</div>` +
      (at.parent || mayPutBack ? `<div class="row">${at.parent ? button("moveout", "Move out to the board") : ""}${mayPutBack ? button("putback", "Put back in its unit") : ""}</div>` : "") +
      (mayReset ? `<div class="row">${button("resetinside", "Default cards inside")}</div>` : "") +
      `<div class="row">${button("remove", "Remove", { cls: "danger" })}${button("unselect", "Close")}</div>`);
  }

  function drawAdd() {
    const target = UG.targetOf(layout.objects, selected);
    const kinds = UG.holds(target, s.view);
    const name = objectTitle(target.object);
    const list = kinds.length
      ? `<div class="pitems">${kinds.map((k) => `<button type="button" class="pitem" data-act="add" data-kind="${k}"><b>${esc(L.KINDS[k].label)}</b><small>${esc(L.KINDS[k].about)}</small></button>`).join("")}</div>`
      : `<p class="hint">${esc(name)} is nested as deep as objects go.</p>`;
    setHtml($("eadd"), `<h2>Add objects</h2><p class="addto">Add to: <b>${esc(name)}</b></p>${list}` +
      (UG.count(layout.objects) >= L.MAX_OBJECTS ? `<p class="hint">Up to ${L.MAX_OBJECTS} objects; remove one to add another.</p>` : ""));
  }

  function drawEdit() {
    const pane = $("edit");
    pane.hidden = !editing;
    if (!editing) return;
    drawProps();
    drawAdd();
    const left = unplaced();
    setHtml($("eunits"), left.length ? `<h2>Units not on the board</h2><div class="row">${left.map((u) => `<button type="button" class="btn small" data-act="place" data-unit="${esc(u.id)}">${esc(u.name)}</button>`).join("")}</div>` : "");
    const e = $("elayout");
    if (e.contains(document.activeElement) && document.activeElement.tagName === "SELECT") return;
    setHtml(e, `<h2>Layout</h2><label>Cell size<select data-set="cell">${UG.CELLS.map((c) => `<option value="${c}"${c === cellOf() ? " selected" : ""}>${c} px</option>`).join("")}</select></label>` +
      `<div class="row">${button("starter", "Reset to starter")}${button("default", "Use the event default", { off: !eventDefault || source === "default" })}</div>` +
      `<div class="row">${mayPublish() ? button("publish", "Publish as event default") : ""}${button("revert", "Revert")}</div>`);
  }

  // The page is the window's height (cic-live.css): the board scrolls inside its own box below
  // the toolbar, so both its scroll bars are in view, and the edit pane scrolls beside it.
  function place() {
    placePane();
  }
  window.addEventListener("resize", () => { place(); });

  // Fixed over the board, below the toolbar and the portal's sticky header.
  function placePane() {
    const pane = $("pane");
    const head = document.querySelector("header.top");
    const floor = Math.max(head ? head.getBoundingClientRect().bottom : 0, $("ltools").getBoundingClientRect().bottom);
    const top = Math.round(Math.max(floor, 0) + 8);
    pane.style.top = `${top}px`;
    pane.style.maxHeight = `${window.innerHeight - top - 16}px`;
  }
  window.addEventListener("scroll", placePane, { passive: true });

  function drawPane() {
    const pane = $("pane");
    const c = !editing && detail && cardOf(detail);
    pane.hidden = !c;
    setHtml(pane, c ? `${L.detailHtml(c)}<div class="row">${button("unselect", "Close")}</div>` : "");
  }

  async function persist(what, layoutToSave) {
    try {
      await (what === "publish" ? layouts.publish(layoutToSave) : layouts.save(layoutToSave));
      note = what === "publish" ? "Published as the event default." : layoutToSave ? "Saved." : "";
      return true;
    } catch (e) {
      note = e.message;
      return false;
    } finally {
      redraw();
    }
  }

  function setEditing(on) {
    editing = on;
    moving = false;
    selected = null;
    detail = null;
    root.classList.toggle("editing", on);
    for (const g of grids) g.grid.setStatic(!on);
    redraw();
  }

  /** Moves the selected object's grid node to `to` ({ x, y, w, h } in part). */
  function moveSelected(to) {
    const it = items.get(selected);
    if (!it) return;
    UG.touchParent(layout.objects, selected);
    it.grid.update(it.el, to);
    resized(null, it.el);
    redraw();
  }

  /** What a new object of `kind` shows in `c` (null: the board). */
  function bindFor(kind, c) {
    const v = s.view;
    const bound = UG.boundUnits(layout.objects);
    if (kind === "unit") {
      const kids = c && c.bind ? v.kids(c.bind) : v.top;
      const free = kids.find((u) => !bound.has(u.id) && full(u)) || (c ? kids[0] : null);
      return (free || (v.myUnit && v.byId.get(v.myUnit)) || v.units.find(full) || {}).id;
    }
    if (kind === "member") {
      const placed = new Set((c && c.children || []).filter((x) => x.kind === "member").map((x) => x.bind));
      const under = c && c.bind ? v.membersUnder(c.bind) : [];
      return under.find((m) => !placed.has(m)) || under[0] || me;
    }
    if (kind === "ship") {
      const ships = (c && c.bind ? v.subtree(c.bind) : v.units).filter((u) => u.kind === "ship" && full(u));
      return ships[0] && `ship:${ships[0].id}`;
    }
    if (kind === "rollup" || kind === "alerts") return c && c.bind ? c.bind : undefined;
    return undefined;
  }

  function addObject(kind, unit) {
    syncPositions();
    const target = unit ? { object: null, depth: -1 } : UG.targetOf(layout.objects, selected);
    if (!UG.holds(target, s.view).includes(kind)) return;
    const c = target.object;
    const k = L.KINDS[kind];
    const o = { id: newId(), kind, x: 0, y: 0, w: k.w, h: k.h, bind: unit || bindFor(kind, c) };
    if (k.looks) o.look = kind === "unit" && c && c.look ? c.look : k.looks[0];
    const next = UG.addTo(layout, c ? c.id : null, o);
    if (!next) { note = `Up to ${L.MAX_OBJECTS} objects.`; redraw(); return; }
    layout = next;
    selected = o.id;
    buildGrid();
    redraw();
  }

  root.addEventListener("click", async (event) => {
    const b = event.target.closest("[data-act]");
    if (b) {
      if (b.disabled) return;
      const act = b.dataset.act;
      if (act === "edit") { note = ""; setEditing(true); }
      else if (act === "cancel" || act === "revert") {
        load(source === "own" ? saved : source === "default" ? eventDefault : null);
        if (act === "cancel") setEditing(false); else { selected = null; redraw(); }
      } else if (act === "done") {
        const next = current(true);
        const problems = L.layoutProblems(next);
        if (problems.length) { note = problems.join("; "); redraw(); return; }
        setEditing(false);
        if (await persist("save", next)) { saved = next; source = "own"; }
        load(next);
        redraw();
      } else if (act === "add") addObject(b.dataset.kind);
      else if (act === "place") addObject("unit", b.dataset.unit);
      else if (act === "remove") {
        const id = selected;
        selected = null;
        rebuild(() => { layout = UG.removeFrom(layout, id); });
      } else if (act === "resetinside") {
        rebuild(() => { layout = UG.resetInside(layout, selected) || layout; });
      } else if (act === "moveout" || act === "putback") {
        syncPositions();
        const next = act === "moveout" ? UG.moveOut(layout, selected) : UG.putBack(layout, selected, s.view);
        if (!next) { note = "That would nest too deep."; redraw(); return; }
        rebuild(() => { layout = next; });
      } else if (act === "wider" || act === "narrower") {
        const n = positions().get(selected);
        const at = UG.find(layout.objects, selected);
        const cols = at && at.parent ? at.parent.w : L.COLUMNS;
        if (n) moveSelected({ w: Math.max(1, Math.min(cols - n.x, n.w + (act === "wider" ? 1 : -1))) });
      } else if (act === "unselect") { selected = null; detail = null; redraw(); }
      else if (act === "default") {
        if (await persist("save", null)) { saved = null; setEditing(false); useLayout("default"); }
      } else if (act === "starter") {
        selected = null;
        load(null);
        note = "The starter: Done saves it as your layout.";
        redraw();
      } else if (act === "publish") { const now = current(false); if (await persist("publish", now)) eventDefault = now; }
      return;
    }
    const item = event.target.closest(".grid-stack-item");
    if (editing && item && performance.now() - movedAt < 300) return;
    if (editing && item && item.gridstackNode) { selected = item.gridstackNode.id; redraw(); return; }
    const card = event.target.closest("[data-member]");
    if (!editing && card && L.atLeast(s.view.tier, "lead")) { detail = card.dataset.member; redraw(); }
  });

  // Esc selects the unit around the selection, then nothing.
  document.addEventListener("keydown", (event) => {
    if (!editing || event.key !== "Escape" || !selected) return;
    const at = UG.find(layout.objects, selected);
    selected = at && at.parent ? at.parent.id : null;
    redraw();
  });

  root.addEventListener("change", (event) => {
    const f = event.target.closest("[data-pos]");
    if (!f || !selected) return;
    const v = Number(f.value);
    if (Number.isFinite(v)) moveSelected({ [f.dataset.pos]: Math.round(v) });
  });

  root.addEventListener("input", (event) => {
    const f = event.target.closest("[data-set]");
    if (!f) return;
    const v = f.value;
    if (f.dataset.set === "cell") {
      rebuild(() => { layout.cell = Number(v); });
      return;
    }
    const at = selected && UG.find(layout.objects, selected);
    if (!at) return;
    const o = at.object;
    UG.touchParent(layout.objects, o.id);
    if (f.dataset.set === "label") o.label = v.slice(0, L.LABEL_MAX);
    else o[f.dataset.set] = v || undefined;
    // A unit shown anew gets the default grid of the unit it now shows.
    if (f.dataset.set === "bind" && o.kind === "unit" && UG.untouched(o)) { rebuild(() => { layout = UG.resetInside(layout, o.id) || layout; }); return; }
    drawObject(o);
    if (f.tagName === "SELECT") redraw();
  });

  // Ages and time left move on their own, and a card that stops coming goes OFFLINE.
  setInterval(() => {
    const now = Date.now();
    for (const m of s.cards.keys()) tracker.card(cardOf(m), now, whereOf(m));
    redraw();
  }, 1000);

  // Detail fields leave a sender only while someone has a detail pane open.
  let wanted = null;
  function subscribe() {
    const want = detail && !editing ? detail : "";
    if (want === wanted) return;
    wanted = want;
    feed.subscribe(want ? L.CARD_FIELDS.concat(L.DETAIL_FIELDS) : L.CARD_FIELDS);
  }
  feed.start();
})();
