// The Live page's data feed, behind one small interface so the transport can change:
//
//   const feed = CicFeed.create(kind, options);
//   feed.onSnapshot(fn)   fn({ stream, member, event, structure, you, roster, rollups, cards }):
//                         a full reset, on open and whenever the viewer's structure changes
//   feed.onStructure(fn)  fn({ you?, roster?, rollups? }): only the parts that changed
//   feed.onCard(fn)       fn(card): one card, the latest per member wins
//   feed.onClosed(fn)     fn({ reason }): the feed ended; it must not reconnect by itself
//   feed.subscribe(fields) the field ids the viewer wants now: card fields, plus detail.*
//                          while a detail pane is open (POST /events/{id}/live/subscribe)
//   feed.start(); feed.stop();   stop closes the transport for good
//
// Shapes are fleet-proto's: structure is an EventStructure as the viewer may see it, roster is
// RosterEntry[] with `connected`, rollups is { event: Rollup, units: { [unit id]: Rollup } },
// event is { id, name, state, startMs, endMs, alwaysOn }, and a card is a Card with `status`
// (Status), `ageMs` at sending, and on a ship card `sourceLabel` (ShipSource::label).
//
// A card older than the stale window draws OFFLINE at once (CicLive.liveCard), snapshot or not.
//
// Kinds: "live" is the relay's stream; "mock" is registered by the debug-only fixture script.
(function (root) {
  "use strict";

  const kinds = {};

  /** The on* half of a feed; `emit` is for the transport behind it. */
  function emitter() {
    const fns = { snapshot: [], structure: [], card: [], closed: [] };
    const on = (name) => (fn) => { fns[name].push(fn); };
    return {
      onSnapshot: on("snapshot"),
      onStructure: on("structure"),
      onCard: on("card"),
      onClosed: on("closed"),
      emit(name, data) { for (const fn of fns[name]) fn(data); },
    };
  }

  function register(kind, factory) {
    kinds[kind] = factory;
  }

  function create(kind, options) {
    const factory = kinds[kind] || kinds.live;
    return factory(options || {});
  }

  /** The relay's stream: GET /events/{id}/live/stream (SSE), and its subscribe POST. */
  function liveFeed(options) {
    const feed = emitter();
    const base = `/events/${encodeURIComponent(options.event)}/live`;
    const Source = options.EventSource || root.EventSource;
    const send = options.fetch || ((...a) => root.fetch(...a));
    let source = null;
    let stream = null;
    let wanted = null;
    let sent = null;
    let retry = null;
    let ended = false;

    const end = (reason) => {
      if (ended) return;
      feed.stop();
      feed.emit("closed", { reason });
    };
    const on = (name, fn) => source.addEventListener(name, (e) => {
      let data;
      try { data = JSON.parse(e.data); } catch (_) { return; }
      fn(data);
    });

    async function push() {
      if (ended || stream === null || wanted === null || wanted === sent) return;
      const fields = wanted;
      sent = fields;
      try {
        const r = await send(`${base}/subscribe`, {
          method: "POST", credentials: "same-origin", headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ fields: JSON.parse(fields), stream }),
        });
        if (r.status === 429 && !retry) {
          sent = null;
          retry = setTimeout(() => { retry = null; push(); }, 1000);
        }
      } catch (_) {
        sent = null;
      }
    }

    feed.start = () => {
      if (ended || source) return;
      source = new Source(`${base}/stream`);
      on("snapshot", (snap) => {
        stream = snap.stream;
        sent = null;
        feed.emit("snapshot", snap);
        push();
      });
      on("card", (card) => feed.emit("card", card));
      on("roster", (r) => feed.emit("structure", { you: r.you, roster: r.roster }));
      on("rollup", (r) => feed.emit("structure", { rollups: r.rollups }));
      on("closed", (c) => end(c.reason || "The live feed ended."));
      // EventSource would reconnect by itself; the page never does.
      source.onerror = () => end(stream === null
        ? "The live feed could not open. The event may not be open, or too many live pages are open."
        : "The live feed was lost. Reload the page to reconnect.");
    };
    feed.stop = () => {
      ended = true;
      if (retry) clearTimeout(retry);
      if (source) source.close();
    };
    feed.subscribe = (fields) => {
      wanted = JSON.stringify(fields);
      push();
    };
    if (root.addEventListener) root.addEventListener("pagehide", () => feed.stop());
    return feed;
  }

  register("live", liveFeed);

  const api = { emitter, register, create };
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.CicFeed = api;
})(this);
