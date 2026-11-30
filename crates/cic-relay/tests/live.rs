//! The Live page on the portal port: watchers receive the fleet port's audiences (their own card
//! too), snapshots, subscriptions that shape what senders are asked for, closing on every change
//! of rights within one tick, caps, the Origin rule, and layouts in their own file.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use cic_relay::events::{EventState, KEEP_AFTER_END_MS, Seat, UnitKind};
use cic_relay::layouts::LAYOUTS_FILE;
use cic_relay::relay::{STREAMS_PER_ACCOUNT, STREAMS_PER_ADDRESS};
use common::*;
use fleet_proto::card::{card_fields, detail_fields};
use fleet_proto::{Identity, Message, Subscription};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;

fn ident() -> Identity {
    Identity::generate().unwrap()
}

/// A portal session for `user`, as signing in makes one; returns the cookie.
fn session(server: &Server, user: &str) -> String {
    let now = server.relay.now_ms();
    let token = server
        .relay
        .auth()
        .start_session(user, None, false, now)
        .unwrap();
    format!("cic_session={token}")
}

fn origin(addr: SocketAddr) -> String {
    format!("Origin: http://{addr}")
}

/// An open Live page stream, read event by event.
struct Stream {
    reader: BufReader<TcpStream>,
    text: String,
    ended: bool,
}

/// The answer to a request that did not open a stream.
#[derive(Debug)]
struct Answer {
    status: u16,
}

async fn send_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[String],
    body: &str,
) -> BufReader<TcpStream> {
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    for h in headers {
        request.push_str(h);
        request.push_str("\r\n");
    }
    if method != "GET" {
        request.push_str("Content-Type: application/json\r\n");
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    request.push_str(body);
    tcp.write_all(request.as_bytes()).await.unwrap();
    BufReader::new(tcp)
}

async fn read_head(reader: &mut BufReader<TcpStream>) -> String {
    let mut head = String::new();
    loop {
        let mut line = String::new();
        let n = timeout(WAIT, reader.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        if n == 0 || line == "\r\n" {
            return head;
        }
        head.push_str(&line);
    }
}

fn status_of(head: &str) -> u16 {
    head.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap()
}

/// Opens the stream of `event` with `headers`, or returns the refusal.
async fn open_with(server: &Server, event: &str, headers: &[String]) -> Result<Stream, Answer> {
    let path = format!("/events/{event}/live/stream");
    let mut reader = send_request(server.admin, "GET", &path, headers, "").await;
    let head = read_head(&mut reader).await;
    let status = status_of(&head);
    if status != 200 {
        return Err(Answer { status });
    }
    let lower = head.to_ascii_lowercase();
    assert!(lower.contains("content-type: text/event-stream"), "{head}");
    assert!(lower.contains("x-accel-buffering: no"), "{head}");
    assert!(lower.contains("cache-control: no-store"), "{head}");
    Ok(Stream {
        reader,
        text: String::new(),
        ended: false,
    })
}

async fn open(server: &Server, event: &str, cookie: &str) -> Stream {
    open_with(server, event, &[format!("Cookie: {cookie}")])
        .await
        .expect("the stream opens")
}

impl Stream {
    /// One chunk of the chunked body into `text`; false at its end.
    async fn chunk(&mut self) -> bool {
        let mut size = String::new();
        if self.reader.read_line(&mut size).await.unwrap_or(0) == 0 {
            return false;
        }
        let n = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
        if n == 0 {
            return false;
        }
        let mut data = vec![0; n + 2];
        if self.reader.read_exact(&mut data).await.is_err() {
            return false;
        }
        self.text.push_str(&String::from_utf8_lossy(&data[..n]));
        true
    }

    /// The next event and its data within `wait`, keep-alive comments skipped; `None` if none
    /// came or the stream ended.
    async fn next_within(&mut self, wait: Duration) -> Option<(String, Value)> {
        let until = Instant::now() + wait;
        loop {
            while let Some(at) = self.text.find("\n\n") {
                let block: String = self.text.drain(..at + 2).collect();
                let mut name = String::from("message");
                let mut data = String::new();
                for line in block.lines() {
                    if let Some(v) = line.strip_prefix("event:") {
                        name = v.trim().to_owned();
                    } else if let Some(v) = line.strip_prefix("data:") {
                        data.push_str(v.trim_start());
                    }
                }
                if !data.is_empty() {
                    return Some((name, serde_json::from_str(&data).unwrap()));
                }
            }
            if self.ended {
                return None;
            }
            let left = until.checked_duration_since(Instant::now())?;
            match timeout(left, self.chunk()).await {
                Ok(true) => {}
                Ok(false) => self.ended = true,
                Err(_) => return None,
            }
        }
    }

    async fn next(&mut self) -> Option<(String, Value)> {
        self.next_within(WAIT).await
    }

    /// The next event named `name`, skipping others.
    async fn next_named(&mut self, name: &str, wait: Duration) -> Option<Value> {
        let until = Instant::now() + wait;
        loop {
            let left = until.checked_duration_since(Instant::now())?;
            let (n, data) = self.next_within(left).await?;
            if n == name {
                return Some(data);
            }
        }
    }

    /// Every event that arrives until the stream is quiet for `wait`.
    async fn drain(&mut self, wait: Duration) -> Vec<(String, Value)> {
        let mut seen = Vec::new();
        while let Some(e) = self.next_within(wait).await {
            seen.push(e);
        }
        seen
    }

    async fn snapshot(&mut self) -> Value {
        let (name, data) = self.next().await.expect("a snapshot first");
        assert_eq!(name, "snapshot", "{data}");
        data
    }

    /// The `closed` reason, read through anything before it, and that the stream then ends.
    async fn closed_within(&mut self, wait: Duration) -> Option<String> {
        let reason = self.next_named("closed", wait).await?["reason"]
            .as_str()
            .map(str::to_owned);
        assert!(self.drain(QUIET).await.is_empty());
        assert!(self.ended, "the stream ends after closed");
        reason
    }
}

/// A plain request to the portal: status and body.
async fn request(
    server: &Server,
    method: &str,
    path: &str,
    headers: &[String],
    body: &str,
) -> (u16, String) {
    let mut reader = send_request(server.admin, method, path, headers, body).await;
    let mut raw = Vec::new();
    timeout(WAIT, reader.read_to_end(&mut raw))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    (status_of(head), body.to_owned())
}

/// A write from the portal's own page: the session cookie and its Origin.
fn page(server: &Server, cookie: &str) -> Vec<String> {
    vec![format!("Cookie: {cookie}"), origin(server.admin)]
}

/// Cards (member and ship) by the member field.
fn card_members(events: &[(String, Value)]) -> BTreeSet<String> {
    events
        .iter()
        .filter(|(n, _)| n == "card")
        .filter_map(|(_, c)| c["member"].as_str().map(str::to_owned))
        .collect()
}

/// The plan's structure: an admiral; a fleet with two ships (one with a captain); a wing with
/// a squadron of one fighter; a ground force with a squad; and one Unassigned member.
struct Op {
    event: String,
    ids: BTreeMap<&'static str, String>,
    ship1: String,
}

const NAMES: [&str; 13] = [
    "adm", "fc", "cap", "pil", "crew", "pil2", "wc", "sc", "p1", "gc", "sqc", "sol", "loose",
];

fn op(server: &Server) -> Op {
    let event = server.open_event("Op");
    let ids: BTreeMap<&'static str, String> = NAMES.iter().map(|n| (*n, server.user(n))).collect();
    let id = |n: &str| ids[n].clone();
    let all: Vec<&str> = ids.values().map(String::as_str).collect();
    server.add(&event, &all);
    server.admiral(&event, &id("adm"));
    let fleet = server.unit(&event, UnitKind::Fleet, "First", None);
    let ship1 = server.unit(&event, UnitKind::Ship, "Carrack", Some(&fleet));
    let ship2 = server.unit(&event, UnitKind::Ship, "Cutlass", Some(&fleet));
    server.lead(&event, &fleet, &id("fc"));
    server.lead(&event, &ship1, &id("cap"));
    server.seat(&event, &id("pil"), &ship1, Seat::Pilot);
    server.seat(&event, &id("crew"), &ship1, Seat::Crew);
    server.seat(&event, &id("pil2"), &ship2, Seat::Pilot);
    let wing = server.unit(&event, UnitKind::Wing, "Air", None);
    let squadron = server.unit(&event, UnitKind::Squadron, "Red", Some(&wing));
    server.lead(&event, &wing, &id("wc"));
    server.lead(&event, &squadron, &id("sc"));
    server.seat(&event, &id("p1"), &squadron, Seat::Pilot);
    let ground = server.unit(&event, UnitKind::Ground, "Ground", None);
    let squad = server.unit(&event, UnitKind::Squad, "Alpha", Some(&ground));
    server.lead(&event, &ground, &id("gc"));
    server.lead(&event, &squad, &id("sqc"));
    server.seat(&event, &id("sol"), &squad, Seat::Soldier);
    Op { event, ids, ship1 }
}

#[tokio::test]
async fn watchers_receive_the_fleet_audience_and_their_own_card() {
    let server = start().await;
    let o = op(&server);
    let mut fleet = BTreeMap::new();
    let mut streams = BTreeMap::new();
    for n in NAMES {
        let key = ident();
        let conn = member(&server, &key, &o.ids[n]).await;
        fleet.insert(n, (key, conn));
        let cookie = session(&server, &o.ids[n]);
        let mut s = open(&server, &o.event, &cookie).await;
        let snap = s.snapshot().await;
        assert_eq!(snap["member"], json!(o.ids[n]));
        assert_eq!(snap["event"]["id"], json!(o.event));
        streams.insert(n, s);
    }
    for (_, c) in fleet.values_mut() {
        c.drain().await;
    }
    for s in streams.values_mut() {
        s.drain(Duration::from_millis(100)).await;
    }
    let structure = server.relay.events().get(&o.event).unwrap().structure();
    let ship_card = format!("ship:{}", o.ship1);

    for from in NAMES {
        let card = card_of(&fleet[from].0, "77%");
        fleet
            .get_mut(from)
            .unwrap()
            .1
            .send(&Message::Card { card })
            .await;
        tokio::time::sleep(Duration::from_millis(700)).await;
        let mut by_fleet = BTreeSet::new();
        let mut ship_by_fleet = BTreeSet::new();
        for (name, (_, conn)) in fleet.iter_mut() {
            for m in conn.waiting(Duration::from_millis(30)).await {
                if let Message::Card { card } = m {
                    if card.member == o.ids[from] {
                        by_fleet.insert(*name);
                    } else if card.member == ship_card {
                        ship_by_fleet.insert(*name);
                    }
                }
            }
        }
        let mut by_watchers = BTreeSet::new();
        let mut ship_by_watchers = BTreeSet::new();
        for (name, s) in streams.iter_mut() {
            let got = card_members(&s.drain(Duration::from_millis(60)).await);
            if got.contains(&o.ids[from]) {
                by_watchers.insert(*name);
            }
            if got.contains(&ship_card) {
                ship_by_watchers.insert(*name);
            }
        }
        let audience: BTreeSet<&str> = NAMES
            .iter()
            .copied()
            .filter(|n| structure.card_audience(&o.ids[from]).contains(&o.ids[*n]))
            .collect();
        let mut fleet_and_self = by_fleet.clone();
        fleet_and_self.insert(from);
        assert_eq!(
            by_watchers, fleet_and_self,
            "{from}: the fleet port's, plus their own"
        );
        assert_eq!(by_watchers, audience, "{from}: fleet-proto's card audience");
        // A ship card goes to the ship's watchers as to its fleet connections, the source's
        // own watcher included.
        if from == "pil" {
            let mut want = ship_by_fleet.clone();
            want.insert("pil");
            assert_eq!(ship_by_watchers, want, "the ship card");
            assert!(ship_by_watchers.contains("crew"));
        }
        if from == "loose" {
            assert_eq!(
                by_watchers,
                BTreeSet::from(["loose"]),
                "Unassigned: their own only"
            );
        }
    }
}

#[tokio::test]
async fn an_unassigned_watcher_sees_only_their_own_card_and_admins_without_a_role_nothing() {
    let server = start().await;
    let o = op(&server);
    let (kl, kp) = (ident(), ident());
    let mut loose = member(&server, &kl, &o.ids["loose"]).await;
    let mut pil = member(&server, &kp, &o.ids["pil"]).await;
    loose.drain().await;
    pil.drain().await;
    loose
        .send(&Message::Card {
            card: card_of(&kl, "50%"),
        })
        .await;
    pil.send(&Message::Card {
        card: card_of(&kp, "60%"),
    })
    .await;
    tokio::time::sleep(QUIET).await;

    let mut s = open(&server, &o.event, &session(&server, &o.ids["loose"])).await;
    let snap = s.snapshot().await;
    let cards: Vec<&str> = snap["cards"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["member"].as_str())
        .collect();
    assert_eq!(cards, [o.ids["loose"].as_str()], "{snap}");
    let card = &snap["cards"][0];
    assert!(
        card["ageMs"].as_u64().is_some(),
        "each card carries its age"
    );
    assert_eq!(card["status"], json!("UP"));
    assert!(snap["structure"]["units"].as_array().unwrap().is_empty());
    pil.send(&Message::Card {
        card: card_of(&kp, "61%"),
    })
    .await;
    assert!(card_members(&s.drain(QUIET).await).is_empty());

    // The admiral's snapshot has both cards it may see, and roll-ups.
    let mut adm = open(&server, &o.event, &session(&server, &o.ids["adm"])).await;
    let snap = adm.snapshot().await;
    let members: BTreeSet<&str> = snap["cards"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["member"].as_str())
        .collect();
    assert!(members.contains(o.ids["pil"].as_str()));
    assert!(!members.contains(o.ids["loose"].as_str()));
    assert!(
        snap["rollups"]["units"][&o.ship1]["text"].is_string(),
        "{snap}"
    );
    assert!(
        snap["roster"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e.get("key").is_none() && e["connected"].is_boolean())
    );

    // A server admin with no place in the event: no stream.
    let root = server.user("root");
    server
        .relay
        .update_users(|auth| {
            auth.file.by_id_mut(&root).unwrap().admin = true;
            Ok(())
        })
        .unwrap();
    let refused = open_with(
        &server,
        &o.event,
        &[format!("Cookie: {}", session(&server, &root))],
    )
    .await
    .err()
    .unwrap();
    assert_eq!(refused.status, 403, "{refused:?}");
    // Signed out, or no such event.
    let r = open_with(&server, &o.event, &[]).await.err().unwrap();
    assert_eq!(r.status, 401);
    let cookie = session(&server, &o.ids["adm"]);
    let r = open_with(&server, "nope", &[format!("Cookie: {cookie}")])
        .await
        .err()
        .unwrap();
    assert_eq!(r.status, 404);
}

async fn next_ask(conn: &mut Conn) -> Option<Subscription> {
    loop {
        match conn.recv_within(Duration::from_secs(3)).await {
            Ok(Some(Message::Subscribe { subscription })) => return Some(subscription),
            Ok(Some(_)) => {}
            Ok(None) | Err(()) => return None,
        }
    }
}

fn asks_detail(s: &Subscription) -> bool {
    s.fields.iter().any(|f| f.starts_with("detail."))
}

fn fields_body(detail: bool, stream: Option<&Value>) -> String {
    let mut fields: Vec<&str> = card_fields().map(|f| f.id).collect();
    if detail {
        fields.extend(detail_fields().map(|f| f.id));
    }
    match stream {
        Some(s) => json!({ "fields": fields, "stream": s }).to_string(),
        None => json!({ "fields": fields }).to_string(),
    }
}

#[tokio::test]
async fn detail_is_asked_of_a_sender_only_while_a_watcher_subscribes_to_it() {
    let server = start().await;
    let o = op(&server);
    let kp = ident();
    let mut pil = member(&server, &kp, &o.ids["pil"]).await;
    pil.drain().await;
    let cookie = session(&server, &o.ids["crew"]);
    let mut s = open(&server, &o.event, &cookie).await;
    let snap = s.snapshot().await;
    assert!(
        !pil.waiting(QUIET)
            .await
            .iter()
            .any(|m| matches!(m, Message::Subscribe { .. })),
        "a watcher with no subscription asks for nothing new"
    );
    let path = format!("/events/{}/live/subscribe", o.event);
    let (status, _) = request(
        &server,
        "POST",
        &path,
        &page(&server, &cookie),
        &fields_body(true, Some(&snap["stream"])),
    )
    .await;
    assert_eq!(status, 204);
    let ask = next_ask(&mut pil).await.expect("the sender is asked");
    assert!(asks_detail(&ask), "{ask:?}");

    let (status, _) = request(
        &server,
        "POST",
        &path,
        &page(&server, &cookie),
        &fields_body(false, None),
    )
    .await;
    assert_eq!(status, 204);
    assert!(!asks_detail(
        &next_ask(&mut pil).await.expect("asked again")
    ));

    // Open again, then the page goes: asked without the detail.
    let (status, _) = request(
        &server,
        "POST",
        &path,
        &page(&server, &cookie),
        &fields_body(true, None),
    )
    .await;
    assert_eq!(status, 204);
    assert!(asks_detail(&next_ask(&mut pil).await.unwrap()));
    drop(s);
    let ask = next_ask(&mut pil)
        .await
        .expect("asked when the stream goes");
    assert!(!asks_detail(&ask), "{ask:?}");

    // Outside the sender's audience, a watcher's subscription asks nothing of it.
    let other = session(&server, &o.ids["pil2"]);
    let _s2 = open(&server, &o.event, &other).await;
    let (status, _) = request(
        &server,
        "POST",
        &path,
        &page(&server, &other),
        &fields_body(true, None),
    )
    .await;
    assert_eq!(status, 204);
    assert!(next_ask(&mut pil).await.is_none());

    // No stream, a bad body, or a foreign Origin.
    let none = session(&server, &o.ids["sol"]);
    let (status, _) = request(
        &server,
        "POST",
        &path,
        &page(&server, &none),
        &fields_body(false, None),
    )
    .await;
    assert_eq!(status, 409);
    let (status, _) = request(
        &server,
        "POST",
        &path,
        &page(&server, &other),
        "{\"fields\": 3}",
    )
    .await;
    assert_eq!(status, 400);
    let foreign = vec![
        format!("Cookie: {other}"),
        "Origin: http://evil.example".to_owned(),
    ];
    let (status, _) = request(&server, "POST", &path, &foreign, &fields_body(true, None)).await;
    assert_eq!(status, 403);
}

/// Opens a stream for `who` in a fresh op and drains its snapshot.
async fn watching(server: &Server, o: &Op, who: &str) -> Stream {
    let mut s = open(server, &o.event, &session(server, &o.ids[who])).await;
    s.snapshot().await;
    s
}

/// One tick, and room for a loaded test machine.
const ONE_TICK: Duration = Duration::from_millis(2500);

#[tokio::test]
async fn every_change_of_rights_ends_the_stream_within_a_tick_with_its_reason() {
    let server = start().await;
    let o = op(&server);
    let now = server.relay.now_ms();
    let admin = cic_relay::events::Actor {
        user: "test-admin",
        admin: true,
    };

    let mut s = watching(&server, &o, "crew").await;
    let t = Instant::now();
    server.edit(&o.event, |ev| ev.remove(admin, &o.ids["crew"], true, now));
    let reason = s.closed_within(ONE_TICK).await.expect("closed on a kick");
    assert!(reason.contains("kicked"), "{reason}");
    assert!(t.elapsed() < ONE_TICK);

    let mut s = watching(&server, &o, "sol").await;
    server.edit(&o.event, |ev| ev.remove(admin, &o.ids["sol"], false, now));
    assert!(s.closed_within(ONE_TICK).await.unwrap().contains("removed"));

    let mut s = watching(&server, &o, "pil").await;
    server
        .relay
        .update_users(|auth| {
            auth.file.by_id_mut(&o.ids["pil"]).unwrap().revoked = true;
            Ok(())
        })
        .unwrap();
    assert!(
        s.closed_within(ONE_TICK)
            .await
            .unwrap()
            .contains("disabled")
    );

    // Signed out everywhere: the session goes, and the next tick sees it.
    let mut s = watching(&server, &o, "cap").await;
    server.relay.auth().end_sessions_of(&o.ids["cap"], None);
    let t = Instant::now();
    assert!(
        s.closed_within(ONE_TICK)
            .await
            .unwrap()
            .contains("signed out")
    );
    assert!(t.elapsed() < ONE_TICK);

    // The account deleted, as the portal does it.
    let mut s = watching(&server, &o, "p1").await;
    let p1 = o.ids["p1"].clone();
    server
        .relay
        .update_events(|file| {
            file.drop_user(&p1);
            Ok(())
        })
        .unwrap();
    server
        .relay
        .update_users(|auth| {
            auth.file.users.retain(|u| u.id != p1);
            Ok(())
        })
        .unwrap();
    assert!(s.closed_within(ONE_TICK).await.is_some());

    let mut a = watching(&server, &o, "adm").await;
    let mut b = watching(&server, &o, "fc").await;
    let admin_actor = admin;
    server.edit(&o.event, |ev| ev.set_state(admin_actor, EventState::Closed));
    assert!(a.closed_within(ONE_TICK).await.unwrap().contains("closed"));
    assert!(b.closed_within(ONE_TICK).await.unwrap().contains("closed"));
    let r = open_with(
        &server,
        &o.event,
        &[format!("Cookie: {}", session(&server, &o.ids["adm"]))],
    )
    .await
    .err()
    .unwrap();
    assert_eq!(r.status, 403, "a closed event has no stream");

    server.edit(&o.event, |ev| ev.set_state(admin_actor, EventState::Open));
    let mut s = watching(&server, &o, "wc").await;
    let event = o.event.clone();
    server
        .relay
        .update_events(|file| Ok(file.delete(&event)))
        .unwrap();
    assert!(s.closed_within(ONE_TICK).await.unwrap().contains("deleted"));

    assert_eq!(server.relay.fleet().watching(&o.event), 0);
    let m = server.relay.metrics.render();
    assert!(m.contains("cic_streams_open 0"), "{m}");
}

#[tokio::test]
async fn streams_are_capped_per_account_per_address_and_in_all() {
    let server = start_with("live_streams = 30\n").await;
    let event = server.open_event("Op");
    let users: Vec<String> = (0..8).map(|i| server.user(&format!("u{i}"))).collect();
    let refs: Vec<&str> = users.iter().map(String::as_str).collect();
    server.add(&event, &refs);

    let mut open_ones = Vec::new();
    let cookie = session(&server, &users[0]);
    for _ in 0..STREAMS_PER_ACCOUNT {
        open_ones.push(open(&server, &event, &cookie).await);
    }
    let r = open_with(&server, &event, &[format!("Cookie: {cookie}")])
        .await
        .err()
        .unwrap();
    assert_eq!(r.status, 429, "a fourth stream for one account");

    'fill: for u in &users[1..] {
        let cookie = session(&server, u);
        for _ in 0..STREAMS_PER_ACCOUNT {
            if open_ones.len() == STREAMS_PER_ADDRESS {
                break 'fill;
            }
            open_ones.push(open(&server, &event, &cookie).await);
        }
    }
    let fresh = session(&server, &users[7]);
    let r = open_with(&server, &event, &[format!("Cookie: {fresh}")])
        .await
        .err()
        .unwrap();
    assert_eq!(r.status, 429, "the 21st stream from one address");
    open_ones.pop();
    tokio::time::sleep(QUIET).await;
    open_ones.push(open(&server, &event, &fresh).await);

    let small = start_with("live_streams = 2\n").await;
    let ev = small.open_event("Op");
    let (a, b) = (small.user("a"), small.user("b"));
    small.add(&ev, &[&a, &b]);
    let _one = open(&small, &ev, &session(&small, &a)).await;
    let _two = open(&small, &ev, &session(&small, &a)).await;
    let r = open_with(&small, &ev, &[format!("Cookie: {}", session(&small, &b))])
        .await
        .err()
        .unwrap();
    assert_eq!(r.status, 429, "the total");
    let m = small.relay.metrics.render();
    assert!(m.contains("cic_streams_refused_total 1"), "{m}");
}

#[tokio::test]
async fn a_burst_of_cards_arrives_as_the_latest_card() {
    let server = start().await;
    let o = op(&server);
    let kp = ident();
    let mut pil = member(&server, &kp, &o.ids["pil"]).await;
    pil.drain().await;
    let mut s = watching(&server, &o, "crew").await;
    for hull in ["10%", "20%", "30%", "40%", "50%", "60%"] {
        pil.send(&Message::Card {
            card: card_of(&kp, hull),
        })
        .await;
    }
    let seen = s.drain(Duration::from_millis(700)).await;
    let hulls: Vec<String> = seen
        .iter()
        .filter(|(n, c)| n == "card" && c["member"] == json!(o.ids["pil"]))
        .map(|(_, c)| {
            c["fields"]["ship.hull"]["text"]
                .as_str()
                .unwrap_or("")
                .to_owned()
        })
        .collect();
    assert!(!hulls.is_empty() && hulls.len() < 6, "{hulls:?}");
    assert_eq!(hulls.last().map(String::as_str), Some("60%"), "{seen:?}");
    let m = server.relay.metrics.render();
    assert!(!m.contains("cic_stream_cards_dropped_total 0"), "{m}");
}

#[tokio::test]
async fn a_foreign_origin_is_refused_and_none_accepted() {
    let server = start().await;
    let o = op(&server);
    let cookie = session(&server, &o.ids["adm"]);
    let with = |extra: &str| vec![format!("Cookie: {cookie}"), extra.to_owned()];
    for bad in [
        "Origin: http://evil.example".to_owned(),
        "Origin: null".to_owned(),
        "Sec-Fetch-Site: cross-site".to_owned(),
        "Sec-Fetch-Site: same-site".to_owned(),
    ] {
        let r = open_with(&server, &o.event, &with(&bad))
            .await
            .err()
            .unwrap();
        assert_eq!(r.status, 403, "{bad}");
    }
    for good in [
        origin(server.admin),
        "Sec-Fetch-Site: same-origin".to_owned(),
        "Sec-Fetch-Site: none".to_owned(),
    ] {
        let mut s = open_with(&server, &o.event, &with(&good)).await.unwrap();
        s.snapshot().await;
    }
    let mut s = open(&server, &o.event, &cookie).await;
    s.snapshot().await;
}

fn layout(objects: Value) -> Value {
    json!({ "layout": { "schemaVersion": 3, "columns": 24, "cell": 80, "rows": 6, "objects": objects } })
}

fn unit_object(id: &str, bind: &str) -> Value {
    json!({ "id": id, "kind": "unit", "x": 0, "y": 0, "w": 6, "h": 6, "bind": bind, "look": "cards", "label": "Main" })
}

#[tokio::test]
async fn layouts_round_trip_validate_and_go_with_their_event_and_account() {
    let server = start().await;
    let o = op(&server);
    let crew = session(&server, &o.ids["crew"]);
    let adm = session(&server, &o.ids["adm"]);
    let path = format!("/events/{}/layout", o.event);
    let default = format!("{path}/default");

    let (status, body) = request(&server, "GET", &path, &page(&server, &crew), "").await;
    assert_eq!(status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({ "own": null, "eventDefault": null })
    );
    let mine = layout(json!([unit_object("o1", &o.ship1)]));
    let (status, _) = request(
        &server,
        "PUT",
        &path,
        &page(&server, &crew),
        &mine.to_string(),
    )
    .await;
    assert_eq!(status, 204);
    let published = layout(json!([
        { "id": "h", "kind": "header", "x": 0, "y": 0, "w": 24, "h": 1 },
        { "id": "r", "kind": "rollup", "x": 0, "y": 1, "w": 3, "h": 2 },
    ]));
    let (status, _) = request(
        &server,
        "PUT",
        &default,
        &page(&server, &crew),
        &published.to_string(),
    )
    .await;
    assert_eq!(status, 403, "only the admiral or an admin publishes");
    let (status, _) = request(
        &server,
        "POST",
        &default,
        &page(&server, &adm),
        &published.to_string(),
    )
    .await;
    assert_eq!(status, 204);
    let (_, body) = request(&server, "GET", &path, &page(&server, &crew), "").await;
    let got: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(got["own"], mine["layout"]);
    assert_eq!(got["eventDefault"], published["layout"]);
    let (_, body) = request(&server, "GET", &path, &page(&server, &adm), "").await;
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["own"],
        Value::Null
    );

    // Refused: unknown kinds and fields (a card riding along), bad binds, labels, sizes.
    let too_many: Vec<Value> = (0..101)
        .map(|i| json!({ "id": format!("o{i}"), "kind": "timeline", "x": 0, "y": 0, "w": 6, "h": 3 }))
        .collect();
    let mut with_card = unit_object("o1", &o.ship1);
    with_card["card"] = json!({ "fields": { "ship.hull": "77%" } });
    let mut long_label = unit_object("o1", &o.ship1);
    long_label["label"] = json!("x".repeat(41));
    let mut markup = unit_object("o1", &o.ship1);
    markup["label"] = json!("<b>hi</b>");
    for bad in [
        layout(json!([{ "id": "o1", "kind": "chart", "x": 0, "y": 0, "w": 6, "h": 6 }])),
        layout(json!([with_card])),
        layout(json!([unit_object("o1", "ship:x y")])),
        layout(
            json!([{ "id": "o1", "kind": "ship", "x": 0, "y": 0, "w": 4, "h": 3, "bind": "u1" }]),
        ),
        layout(json!([long_label])),
        layout(json!([markup])),
        layout(json!([{ "id": "o1", "kind": "unit", "x": 20, "y": 0, "w": 6, "h": 6 }])),
        layout(Value::Array(too_many)),
        json!({ "layout": { "schemaVersion": 4, "columns": 24, "objects": [] } }),
        json!({ "layout": { "schemaVersion": 3, "columns": 24, "cell": 70, "objects": [] } }),
        json!({ "layout": [], "cards": [] }),
    ] {
        let (status, body) = request(
            &server,
            "PUT",
            &path,
            &page(&server, &crew),
            &bad.to_string(),
        )
        .await;
        assert_eq!(status, 400, "{bad}: {body}");
    }
    let huge = format!(
        "{{\"layout\": null, \"pad\": \"{}\"}}",
        "x".repeat(70 * 1024)
    );
    let (status, _) = request(&server, "PUT", &path, &page(&server, &crew), &huge).await;
    assert_eq!(status, 413);
    let foreign = vec![
        format!("Cookie: {crew}"),
        "Origin: http://evil.example".to_owned(),
    ];
    let (status, _) = request(&server, "PUT", &path, &foreign, &mine.to_string()).await;
    assert_eq!(status, 403);
    let outsider = server.user("outsider");
    let (status, _) = request(
        &server,
        "PUT",
        &path,
        &page(&server, &session(&server, &outsider)),
        &mine.to_string(),
    )
    .await;
    assert_eq!(status, 403);

    // Their own file, never events.json, and no card data in it.
    let kp = ident();
    let mut pil = member(&server, &kp, &o.ids["pil"]).await;
    pil.drain().await;
    pil.send(&Message::Card {
        card: card_of(&kp, "13%"),
    })
    .await;
    let mut s = watching(&server, &o, "crew").await;
    s.drain(QUIET).await;
    let data = server.dir.path().join("data");
    let saved = std::fs::read_to_string(data.join(LAYOUTS_FILE)).unwrap();
    assert!(
        saved.contains("\"o1\"") && saved.contains(&o.ship1),
        "{saved}"
    );
    assert!(
        !saved.contains("13%") && !saved.contains("ship.hull"),
        "{saved}"
    );
    let events = std::fs::read_to_string(data.join("events.json")).unwrap();
    assert!(
        !events.contains("\"objects\"") && !events.contains("\"o1\""),
        "{events}"
    );

    // Clearing yours.
    let (status, _) = request(
        &server,
        "PUT",
        &path,
        &page(&server, &crew),
        "{\"layout\": null}",
    )
    .await;
    assert_eq!(status, 204);
    let (_, body) = request(&server, "GET", &path, &page(&server, &crew), "").await;
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["own"],
        Value::Null
    );

    // With the account, and with the event.
    let (status, _) = request(
        &server,
        "PUT",
        &path,
        &page(&server, &crew),
        &mine.to_string(),
    )
    .await;
    assert_eq!(status, 204);
    let pil2 = session(&server, &o.ids["pil2"]);
    let (status, _) = request(
        &server,
        "PUT",
        &path,
        &page(&server, &pil2),
        &mine.to_string(),
    )
    .await;
    assert_eq!(status, 204);
    let crew_id = o.ids["crew"].clone();
    server
        .relay
        .update_events(|file| {
            file.drop_user(&crew_id);
            Ok(())
        })
        .unwrap();
    server
        .relay
        .update_users(|auth| {
            auth.file.users.retain(|u| u.id != crew_id);
            Ok(())
        })
        .unwrap();
    {
        let layouts = server.relay.layouts();
        assert!(layouts.file.get(&o.event, Some(&crew_id)).is_none());
        assert!(layouts.file.get(&o.event, Some(&o.ids["pil2"])).is_some());
        assert!(layouts.file.get(&o.event, None).is_some());
    }
    let saved = std::fs::read_to_string(data.join(LAYOUTS_FILE)).unwrap();
    assert!(!saved.contains(&crew_id), "{saved}");

    let event = o.event.clone();
    server
        .relay
        .update_events(|file| Ok(file.delete(&event)))
        .unwrap();
    assert!(server.relay.layouts().file.layouts.is_empty());
    let saved = std::fs::read_to_string(data.join(LAYOUTS_FILE)).unwrap();
    assert!(!saved.contains(&o.event), "{saved}");
}

#[tokio::test]
async fn layouts_are_cleared_with_the_event_seven_days_after_it_ends() {
    let server = start().await;
    let event = server.open_event("Op");
    let a = server.user("a");
    server.add(&event, &[&a]);
    let cookie = session(&server, &a);
    let path = format!("/events/{event}/layout");
    let body = layout(json!([{ "id": "t", "kind": "timeline", "x": 0, "y": 0, "w": 6, "h": 3 }]));
    let (status, _) = request(
        &server,
        "PUT",
        &path,
        &page(&server, &cookie),
        &body.to_string(),
    )
    .await;
    assert_eq!(status, 204);
    assert_eq!(server.relay.layouts().file.layouts.len(), 1);
    let end = server.relay.events().get(&event).unwrap().end_ms();
    server
        .relay
        .clock
        .advance(end - server.relay.now_ms() + KEEP_AFTER_END_MS + 1);
    assert_eq!(server.relay.clear_ended(), [event]);
    assert!(server.relay.layouts().file.layouts.is_empty());
}

/// A member of a fresh open event, signed in; returns the server, the layout path and the cookie.
async fn one_member() -> (Server, String, String) {
    let server = start().await;
    let event = server.open_event("Op");
    let a = server.user("a");
    server.add(&event, &[&a]);
    let cookie = session(&server, &a);
    (server, format!("/events/{event}/layout"), cookie)
}

async fn put(server: &Server, path: &str, cookie: &str, body: &Value) -> (u16, String) {
    request(
        server,
        "PUT",
        path,
        &page(server, cookie),
        &body.to_string(),
    )
    .await
}

async fn own(server: &Server, path: &str, cookie: &str) -> Value {
    let (status, body) = request(server, "GET", path, &page(server, cookie), "").await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_str::<Value>(&body).unwrap()["own"].clone()
}

fn member_object(id: &str, x: u32) -> Value {
    json!({ "id": id, "kind": "member", "x": x, "y": 0, "w": 12, "h": 3, "bind": "u7", "look": "compact" })
}

/// A wing holding two squadrons side by side, one of them holding a ship card on its own 12
/// columns, the other an empty grid.
fn nested_layout() -> Value {
    let mut squadron = unit_object("sq1", "u2");
    squadron["w"] = json!(12);
    squadron["children"] = json!([
        { "id": "s1", "kind": "ship", "x": 0, "y": 0, "w": 12, "h": 3, "bind": "ship:u5" }
    ]);
    let mut other = unit_object("sq2", "u3");
    other["x"] = json!(12);
    other["w"] = json!(12);
    other["children"] = json!([]);
    let mut wing = unit_object("wing", "u1");
    wing["w"] = json!(24);
    wing["children"] = json!([squadron, other]);
    layout(json!([
        { "id": "h", "kind": "header", "x": 0, "y": 0, "w": 24, "h": 1 },
        wing,
    ]))
}

#[tokio::test]
async fn nested_layouts_round_trip_and_older_versions_are_stored_as_version_3() {
    let (server, path, cookie) = one_member().await;
    let nested = nested_layout();
    let (status, body) = put(&server, &path, &cookie, &nested).await;
    assert_eq!(status, 204, "{body}");
    assert_eq!(own(&server, &path, &cookie).await, nested["layout"]);

    // Version 2: 54 px rows, children on their unit's 24 columns.
    let mut v2 = nested_layout();
    v2["layout"]["schemaVersion"] = json!(2);
    v2["layout"]["objects"][1]["children"][0]["w"] = json!(24);
    let (status, body) = put(&server, &path, &cookie, &v2).await;
    assert_eq!(status, 204, "{body}");
    let got = own(&server, &path, &cookie).await;
    assert_eq!(
        (got["schemaVersion"].clone(), got["cell"].clone()),
        (json!(3), json!(72))
    );
    let ship = &got["objects"][1]["children"][0]["children"][0];
    assert_eq!(
        (ship["w"].clone(), ship["h"].clone()),
        (json!(12), json!(2)),
        "{got}"
    );

    let mut old = layout(json!([unit_object("o1", "u1")]));
    old["layout"]["schemaVersion"] = json!(1);
    let (status, body) = put(&server, &path, &cookie, &old).await;
    assert_eq!(status, 204, "{body}");
    let got = own(&server, &path, &cookie).await;
    assert_eq!(got["schemaVersion"], 3);
    let mut upgraded = old["layout"]["objects"].clone();
    upgraded[0]["h"] = json!(5);
    assert_eq!(got["objects"], upgraded, "6 rows of 54 px are 5 of 72");

    // A container four levels down, and a header inside a unit.
    let mut deep = member_object("m", 0);
    for level in (0..4).rev() {
        let mut unit = unit_object(&format!("c{level}"), "u1");
        unit["w"] = json!(24);
        unit["children"] = json!([deep]);
        deep = unit;
    }
    let mut header_inside = unit_object("w", "u1");
    header_inside["children"] =
        json!([{ "id": "h", "kind": "header", "x": 0, "y": 0, "w": 24, "h": 1 }]);
    let mut wide_child = unit_object("w", "u1");
    wide_child["children"] = json!([member_object("m", 18)]);
    for (bad, says) in [
        (layout(json!([deep])), "levels inside others"),
        (layout(json!([header_inside])), "goes on the board"),
        (layout(json!([wide_child])), "outside the grid"),
    ] {
        let (status, body) = put(&server, &path, &cookie, &bad).await;
        assert_eq!(status, 400, "{bad}: {body}");
        assert!(body.contains(says), "{body}");
    }
    assert_eq!(
        own(&server, &path, &cookie).await,
        got,
        "refusals change nothing"
    );
}

#[tokio::test]
async fn a_version_1_layouts_file_loads_and_is_served_as_version_3() {
    let (first, path, _) = one_member().await;
    let a = first.relay.auth().file.by_name("a").unwrap().id.clone();
    let saved = layout(json!([unit_object("o1", "u1")]));
    let (status, _) = put(&first, &path, &session(&first, &a), &saved).await;
    assert_eq!(status, 204);

    // The same data folder, its layouts written by the version before nesting.
    let old_data = first.dir.path().join("data");
    let server = start_from("", |data| {
        for entry in std::fs::read_dir(&old_data).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                std::fs::copy(entry.path(), data.join(entry.file_name())).unwrap();
            }
        }
        let file = data.join(LAYOUTS_FILE);
        let mut layouts: Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(layouts["schemaVersion"], 1, "the file format stays 1");
        layouts["layouts"][0]["layout"]["schemaVersion"] = json!(1);
        std::fs::write(&file, layouts.to_string()).unwrap();
    })
    .await;
    let cookie = session(&server, &a);
    let got = own(&server, &path, &cookie).await;
    let mut upgraded = saved["layout"].clone();
    upgraded["objects"][0]["h"] = json!(5);
    upgraded["cell"] = json!(72);
    assert_eq!(got, upgraded, "served as version 3");

    let mut next = saved.clone();
    next["layout"]["rows"] = json!(9);
    let (status, _) = put(&server, &path, &cookie, &next).await;
    assert_eq!(status, 204);
    let on_disk: Value = serde_json::from_str(
        &std::fs::read_to_string(server.dir.path().join("data").join(LAYOUTS_FILE)).unwrap(),
    )
    .unwrap();
    assert_eq!(on_disk["schemaVersion"], 1);
    assert_eq!(on_disk["layouts"][0]["layout"]["schemaVersion"], 3);
}

#[tokio::test]
async fn an_always_on_event_reports_its_creation_and_a_rolling_end() {
    let server = start().await;
    let created = server.relay.now_ms();
    let event = server
        .relay
        .update_events(|file| file.create_always_on(ADMIN, "Hangout", "", true, created))
        .unwrap();
    let user = server.user("pilot");
    let handle = server.handle(&user);
    server.edit(&event, |ev| {
        ev.sign_up(
            &user,
            None,
            cic_relay::events::JoinVia::List,
            &handle,
            created,
        )
    });
    server.relay.clock.advance(400 * cic_relay::clock::DAY_MS);
    let cookie = session(&server, &user);
    let mut s = open(&server, &event, &cookie).await;
    let now = server.relay.now_ms();
    let snap = s.snapshot().await;
    assert_eq!(snap["event"]["alwaysOn"], json!(true));
    assert_eq!(snap["event"]["startMs"], json!(created));
    let end = snap["event"]["endMs"].as_i64().unwrap();
    let ahead = cic_relay::events::ALWAYS_ON_AHEAD_MS;
    assert!(end >= now + ahead && end < now + ahead + 60_000, "{end}");
}
