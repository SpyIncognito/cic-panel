// The Live page's relay feed against a stand-in EventSource: node --test crates/cic-relay/tests/js
const test = require("node:test");
const assert = require("node:assert/strict");
const F = require("../../static/cic-feed.js");
const L = require("../../static/cic-live.js");

function harness() {
  const sources = [];
  class Source {
    constructor(url) { this.url = url; this.fns = {}; this.closed = false; sources.push(this); }
    addEventListener(name, fn) { this.fns[name] = fn; }
    close() { this.closed = true; }
    fire(name, data) { this.fns[name]({ data: JSON.stringify(data) }); }
  }
  const posts = [];
  const fetch = async (url, init) => { posts.push({ url, init, body: JSON.parse(init.body) }); return { status: 204, ok: true }; };
  const feed = F.create("live", { event: "ev-1", EventSource: Source, fetch });
  const got = [];
  feed.onSnapshot((x) => got.push(["snapshot", x]));
  feed.onStructure((x) => got.push(["structure", x]));
  feed.onCard((x) => got.push(["card", x]));
  feed.onClosed((x) => got.push(["closed", x]));
  return { feed, sources, posts, got };
}

const flush = () => new Promise((r) => setImmediate(r));

test("the live feed maps the relay's events onto the feed interface", () => {
  const { feed, sources, got } = harness();
  feed.start();
  assert.equal(sources[0].url, "/events/ev-1/live/stream");
  const snap = { stream: "7", member: "u-1", event: { id: "ev-1" }, structure: { units: [] }, you: [], roster: [], rollups: { units: {} }, cards: [] };
  sources[0].fire("snapshot", snap);
  sources[0].fire("card", { member: "u-2", status: "UP", ageMs: 10 });
  sources[0].fire("roster", { you: [], roster: [{ member: "u-2", connected: true }] });
  sources[0].fire("rollup", { rollups: { event: { total: 1 }, units: {} } });
  assert.deepEqual(got.map(([k]) => k), ["snapshot", "card", "structure", "structure"]);
  assert.deepEqual(got[2][1].roster, [{ member: "u-2", connected: true }]);
  assert.deepEqual(got[3][1], { rollups: { event: { total: 1 }, units: {} } });
});

test("closed ends the stream for good, with its reason", () => {
  const { feed, sources, got } = harness();
  feed.start();
  sources[0].fire("closed", { reason: "you were removed from the event" });
  assert.ok(sources[0].closed);
  assert.deepEqual(got, [["closed", { reason: "you were removed from the event" }]]);
  sources[0].onerror();
  feed.start();
  assert.equal(sources.length, 1, "never reopened");
  assert.equal(got.length, 1);
});

test("an error closes the source instead of letting it reconnect", () => {
  const { feed, sources, got } = harness();
  feed.start();
  sources[0].onerror();
  assert.ok(sources[0].closed);
  assert.match(got[0][1].reason, /could not open/);
});

test("subscribe waits for the snapshot's stream id and sends each change once", async () => {
  const { feed, sources, posts } = harness();
  feed.start();
  feed.subscribe(["ship.hull"]);
  await flush();
  assert.equal(posts.length, 0);
  sources[0].fire("snapshot", { stream: "9", cards: [] });
  await flush();
  assert.equal(posts.length, 1);
  assert.equal(posts[0].url, "/events/ev-1/live/subscribe");
  assert.equal(posts[0].init.method, "POST");
  assert.equal(posts[0].init.credentials, "same-origin");
  assert.deepEqual(posts[0].body, { fields: ["ship.hull"], stream: "9" });
  feed.subscribe(["ship.hull"]);
  feed.subscribe(["ship.hull", "detail.power"]);
  await flush();
  assert.equal(posts.length, 2);
  assert.deepEqual(posts[1].body.fields, ["ship.hull", "detail.power"]);
});

test("the event's end reads as the event page writes it", () => {
  const start = Date.UTC(2026, 10, 24, 14, 0);
  const hour = 3600000;
  assert.equal(L.endsAbout(start, start + 3 * hour, "UTC", false), "17:00");
  assert.equal(L.endsAbout(start, start + 12 * hour, "UTC", false), "02:00 next day");
  assert.equal(L.endsAbout(start, start + 48 * hour, "UTC", false), "14:00 on 26 Nov");
  assert.equal(L.endsAbout(start, start + 3 * hour, "UTC", true), "5:00 pm");
  assert.equal(L.startText(start, "UTC", false), "24 Nov, 14:00");
});
