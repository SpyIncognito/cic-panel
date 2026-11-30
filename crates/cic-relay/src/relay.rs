//! The relay's shared state, and the fleet port (fleet-proto 0.4.1, hosted mode).
//!
//! A fleet connection: TLS, then the handshake from `fleet_proto::identity` (hello, the
//! challenge both ways bound to the TLS session, the protocol major check), then `connect`:
//! a connection token binds the key to its account, or a key already bound reattaches. The
//! account then attaches to one open event it is in, picked by the token, by the client, or by
//! the client's choice from `events`. Cards go only to connections attached to the same event,
//! to the audience fleet-proto's rules give over the event's structure as it is at that moment,
//! and the relay adds one ship card per ship. Each member is asked (`subscribe`) for the fields
//! its card's audience subscribed to. Every change to an event or an account pushes
//! each attached member the structure and roster they may see, and drops connections that may
//! no longer be there.
//!
//! Watchers sit beside fleet connections: a signed-in member streaming an open event's Live
//! page in the portal. A watcher is a member like any other, so it receives the cards
//! fleet-proto's audiences give its user, its own card included, a snapshot from memory when
//! it opens, and what changed at most [`STREAM_EVERY`]. Its subscription counts in what each
//! sender is asked for. Kicks, removals, revocations, sign-outs and the event closing end it
//! with `closed`, at the change or within one [`TICK`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use fleet_proto::card::ship_card_id;
use fleet_proto::hello::capability;
use fleet_proto::message::{EventChoice, FrameError, MAX_FRAME_BYTES};
use fleet_proto::ship::{SHIP_STALE_MS, SourceKind};
use fleet_proto::structure::{EventStructure, StructureChange, UnitKind};
use fleet_proto::{
    Card, Hello, Identity, Message, PublicKey, RefusalCode, Status, Subscription, rollup, rollup_as,
};
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt,
};
use tokio::io::{BufReader, split};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;

use crate::auth::Auth;
use crate::binding::{Binding, Issuer};
pub use crate::clock::now_ms;
use crate::clock::{Clock, MINUTE_MS};
use crate::config::Config;
use crate::events::{self, EVENTS_FILE, EventState, EventsFile};
use crate::fleet::{self, attachable, card_for, choices};
use crate::layouts::{self, LAYOUTS_FILE, Layout, Layouts};
use crate::limit::{Bucket, Failures};
use crate::metrics::{Metrics, add};
use crate::store::Store;
use crate::templates::{self, TEMPLATES_FILE, TemplatesFile};
use crate::users::{self, USERS_FILE, UsersFile};

/// The TLS handshake and each handshake message must arrive within this.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// After the welcome, `connect` must arrive within this.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
pub const SOFTWARE: &str = concat!("cic-relay ", env!("CARGO_PKG_VERSION"));
/// `join` is peer to peer only: a relay offers `connect`.
const CAPABILITIES: &[&str] = &[
    capability::CARDS,
    capability::SUBSCRIBE,
    capability::STRUCTURE,
    capability::CONNECT,
    capability::TLS_BINDING,
];
/// Told to a client whose hello lacks `tls-binding`.
pub const BINDING_REQUIRED: &str = "tls-binding required";
/// Told to a client that sends `join`: it has a peer to peer invite, or is too old.
pub const JOIN_NOT_HOSTED: &str = "this is a CIC relay: connect with a connection code from its portal (join is for peer to peer)";
/// Lines a slow connection may fall behind by. Cards past it are dropped for that viewer; a
/// structure push past it closes the connection, so nobody keeps a stale view of their rights.
const OUTBOX: usize = 256;
/// A card line longer than this is dropped.
pub const MAX_CARD_BYTES: usize = 16 * 1024;
/// Cards per connection: a burst, then a steady rate. Cards past it are dropped.
pub const CARD_BURST: u32 = 20;
pub const CARDS_PER_SEC: u32 = 10;
/// Other messages per connection; past it the connection is closed.
pub const MESSAGE_BURST: u32 = 40;
pub const MESSAGES_PER_SEC: u32 = 20;
/// Failed connects per address in [`CONNECT_WINDOW_MS`] before it is refused for a while.
pub const CONNECT_FAILURES: usize = 10;
pub const CONNECT_WINDOW_MS: i64 = 10 * MINUTE_MS;
/// How often ship cards age (stale, then offline) and expired bindings are dropped.
pub const TICK: Duration = Duration::from_secs(1);
/// At most one `subscribe` to a sender in this, its card interval: it applies one only at its
/// next card. A change within it waits for the next [`TICK`].
pub const ASK_GAP_MS: i64 = 500;
/// Live page streams one account, and one address, may have open at once; the total is
/// [`Config::live_streams`].
pub const STREAMS_PER_ACCOUNT: usize = 3;
pub const STREAMS_PER_ADDRESS: usize = 20;
/// Lines a stream may fall behind by; past it the backlog is dropped for a fresh snapshot.
pub const STREAM_OUTBOX: usize = 256;
/// A stream sends what changed at most this often, the latest card of each member winning.
pub const STREAM_EVERY: Duration = Duration::from_millis(250);
/// A card older than this counts as OFFLINE in roll-ups and statuses.
pub const CARD_STALE_MS: u64 = SHIP_STALE_MS;
/// `subscribe` posts per stream: a burst, then a steady rate.
pub const SUBSCRIBE_BURST: u32 = 10;
pub const SUBSCRIBES_PER_SEC: u32 = 2;

#[derive(Debug, thiserror::Error)]
enum ConnError {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Frame(#[from] FrameError),
    /// Told to the peer before closing.
    #[error("refused: {0}")]
    Refused(String, Option<RefusalCode>),
}

fn refuse(reason: impl Into<String>) -> ConnError {
    ConnError::Refused(reason.into(), None)
}

fn refuse_with(code: RefusalCode, reason: impl Into<String>) -> ConnError {
    ConnError::Refused(reason.into(), Some(code))
}

/// Why the relay closed a connection.
#[derive(Debug, Clone)]
struct Kill {
    reason: String,
    code: Option<RefusalCode>,
}

/// An attached connection's outbox and kill switch, from its side.
type Attached = (mpsc::Receiver<Vec<u8>>, watch::Receiver<Option<Kill>>);

/// A connection past `connect`: attached to an event, or choosing one.
struct Live {
    user: String,
    key: PublicKey,
    /// When the account's binding ends; the connection closes then.
    bound_until: i64,
    /// `None` while the client is choosing from `events`.
    event: Option<String>,
    /// The list last sent in `events`, while choosing.
    offered: Vec<EventChoice>,
    subscription: Option<Subscription>,
    /// The fields last asked of this member as a sender; `None` until asked, when it sends
    /// every card field it consents to.
    asked: Option<Subscription>,
    asked_ms: i64,
    /// What its audience wants may have changed since it was last asked.
    ask_due: bool,
    /// The last structure and roster pushed, so an unchanged view is not sent again.
    pushed: Vec<Vec<u8>>,
    outbox: mpsc::Sender<Vec<u8>>,
    kill: watch::Sender<Option<Kill>>,
}

/// One event as the fleet port relays it, rebuilt from the store on every change.
struct View {
    structure: EventStructure,
    /// Account handles of the event's members, which replace the handle on their cards.
    handles: HashMap<String, String>,
    start_ms: i64,
    end_ms: i64,
    /// Its end is renewed on every snapshot: see [`events::Event::reported_end_ms`].
    always_on: bool,
}

/// A member's latest card, as relayed (member and handle rewritten).
struct Report {
    card: Card,
    at: i64,
}

#[derive(Default)]
struct Ship {
    /// The last card with a live source, and when it was built.
    live: Option<(Card, i64)>,
    sent: Option<Card>,
}

type EventUnit = (String, String);

/// One message on a Live page stream: its event name and JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveLine {
    pub event: &'static str,
    pub data: String,
}

/// Why a Live page stream was not opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchRefusal {
    NoSuchEvent,
    /// Not a member, kicked, or the event is not open.
    NotAttachable,
    TooMany,
}

/// Why a stream's `subscribe` was not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscribeRefusal {
    NoStream,
    TooFast,
}

/// Why a layout was not saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveRefusal {
    TooFast,
    NotWritten,
}

/// A signed-in member streaming an open event's Live page.
struct Watcher {
    user: String,
    event: String,
    /// The portal session it was opened with, checked again every tick.
    session: String,
    address: String,
    subscription: Option<Subscription>,
    subscribes: Bucket,
    queue: Vec<LiveLine>,
    /// The latest card of each member (or ship) not yet sent, and when it was relayed.
    pending: BTreeMap<String, (Card, i64)>,
    snapshot_due: bool,
    /// The structure, roster and roll-ups last sent, as sent.
    structure: String,
    roster: String,
    rollups: String,
    rollups_ms: i64,
    kill: watch::Sender<Option<String>>,
}

impl Watcher {
    /// Queues `line`; a full queue is dropped for a fresh snapshot instead.
    fn queue(&mut self, line: LiveLine) {
        if self.queue.len() >= STREAM_OUTBOX {
            self.queue.clear();
            self.pending.clear();
            self.snapshot_due = true;
        } else if !self.snapshot_due {
            self.queue.push(line);
        }
    }
}

/// What one stream flush sends, and its counts for the metrics.
#[derive(Debug, Default)]
pub struct Flushed {
    pub lines: Vec<LiveLine>,
    pub cards: usize,
    pub snapshot: bool,
}

fn age(now: i64, at: i64) -> u64 {
    u64::try_from(now - at).unwrap_or(0)
}

/// A card as a stream sends it: fleet-proto's card with its age, its status, and on a ship
/// card the line naming its source.
fn card_json(card: &Card, at: i64, now: i64) -> Value {
    let age = age(now, at);
    let mut value = serde_json::to_value(card).unwrap_or(Value::Null);
    if let Some(o) = value.as_object_mut() {
        o.insert("ageMs".to_owned(), age.into());
        o.insert(
            "status".to_owned(),
            json!(Status::of(card.state, age >= CARD_STALE_MS)),
        );
        if let Some(source) = &card.source {
            o.insert("sourceLabel".to_owned(), source.label().into());
        }
    }
    value
}

/// `viewer`'s grants and roster, each entry marked connected rather than carrying its key.
fn roster_json(
    view: &View,
    event: &str,
    viewer: &str,
    users: &UsersFile,
    keys: &HashMap<(String, String), PublicKey>,
) -> Value {
    let Message::Roster { you, members } = fleet::roster(&view.structure, viewer, users, |m| {
        keys.get(&(event.to_owned(), m.to_owned())).copied()
    }) else {
        return Value::Null;
    };
    let members: Vec<Value> = members
        .into_iter()
        .map(|entry| {
            let connected = entry.key.is_some();
            let mut value = serde_json::to_value(entry).unwrap_or(Value::Null);
            if let Some(o) = value.as_object_mut() {
                o.remove("key");
                o.insert("connected".to_owned(), connected.into());
            }
            value
        })
        .collect();
    json!({ "you": you, "roster": members })
}

/// The roll-up of each unit `viewer` sees and of all of them together, over the members whose
/// cards they may receive; a member with no card yet, or a stale one, counts as OFFLINE.
fn rollups_json(
    view: &View,
    reports: &HashMap<EventUnit, Report>,
    event: &str,
    viewer: &str,
    now: i64,
) -> Value {
    let s = &view.structure;
    let status = |m: &String| {
        reports
            .get(&(event.to_owned(), m.clone()))
            .map_or(Status::Offline, |r| {
                Status::of(r.card.state, age(now, r.at) >= CARD_STALE_MS)
            })
    };
    let visible = s.visible_units(viewer);
    let mut all = BTreeSet::new();
    let mut units = serde_json::Map::new();
    for u in s.units.iter().filter(|u| visible.contains(&u.id)) {
        let members: Vec<String> = s
            .rollup_members(&u.id)
            .into_iter()
            .filter(|m| s.can_see_card(viewer, m))
            .collect();
        units.insert(
            u.id.clone(),
            json!(rollup_as(u.kind.rollup_label(), members.iter().map(status))),
        );
        all.extend(members);
    }
    json!({ "rollups": { "event": rollup(all.iter().map(status)), "units": units } })
}

/// Why `user`'s account may no longer be used at all.
fn user_problem(users: &UsersFile, user: &str) -> Option<(&'static str, RefusalCode)> {
    match users.by_id(user) {
        None => Some(("the account was deleted", RefusalCode::Revoked)),
        Some(u) if u.revoked => Some(("the account is disabled", RefusalCode::Revoked)),
        Some(_) => None,
    }
}

/// The live connections and what the fleet port relays, behind one lock so a card is always
/// checked against the structure as it is now.
pub struct Fleet {
    live: HashMap<u64, Live>,
    watchers: HashMap<u64, Watcher>,
    /// Stream cards replaced by a later one before they were sent, not yet counted.
    stream_dropped: u64,
    views: HashMap<String, View>,
    reports: HashMap<EventUnit, Report>,
    ships: HashMap<EventUnit, Ship>,
    failures: Failures,
}

impl Fleet {
    /// Whether `user` has a connection attached to `event` now.
    pub fn is_connected(&self, event: &str, user: &str) -> bool {
        self.live
            .values()
            .any(|l| l.event.as_deref() == Some(event) && l.user == user)
    }

    /// The key of each (event, member) attached now on a live binding, as the roster shows it.
    fn live_keys(&self, users: &UsersFile, now: i64) -> HashMap<(String, String), PublicKey> {
        self.live
            .values()
            .filter_map(|l| Some(((l.event.clone()?, l.user.clone()), l.key)))
            .filter(|((_, u), _)| {
                users
                    .by_id(u)
                    .is_some_and(|u| u.binding_live(now).is_some())
            })
            .collect()
    }

    /// The members the roster shows as connected in `event`.
    pub fn connected_members(&self, event: &str, users: &UsersFile, now: i64) -> HashSet<String> {
        self.live_keys(users, now)
            .into_keys()
            .filter_map(|(e, u)| (e == event).then_some(u))
            .collect()
    }

    /// Live page streams open on `event`.
    pub fn watching(&self, event: &str) -> usize {
        self.watchers.values().filter(|w| w.event == event).count()
    }

    pub fn connected_in(&self, event: &str) -> usize {
        self.live
            .values()
            .filter(|l| l.event.as_deref() == Some(event))
            .count()
    }

    /// Closes `conn`; returns the event it was attached to.
    fn close(&mut self, conn: u64, reason: &str, code: Option<RefusalCode>) -> Option<String> {
        let live = self.live.remove(&conn)?;
        let _ = live.kill.send(Some(Kill {
            reason: reason.to_owned(),
            code,
        }));
        live.event
    }

    fn push(&mut self, conn: u64, line: Vec<u8>) {
        let full = self
            .live
            .get(&conn)
            .is_some_and(|l| l.outbox.try_send(line).is_err());
        if full {
            self.close(conn, "too far behind", None);
        }
    }

    fn conns_of(&self, pick: impl Fn(&Live) -> bool) -> Vec<u64> {
        self.live
            .iter()
            .filter(|(_, l)| pick(l))
            .map(|(c, _)| *c)
            .collect()
    }

    /// Why `live` may no longer be connected, from its account.
    fn account_problem(live: &Live, users: &UsersFile) -> Option<(&'static str, RefusalCode)> {
        if let Some(problem) = user_problem(users, &live.user) {
            return Some(problem);
        }
        match users
            .by_id(&live.user)
            .and_then(|u| u.hardpoint.binding.as_ref())
        {
            Some(b) if b.key == live.key => None,
            _ => Some((
                "this Hardpoint is no longer bound to the account",
                RefusalCode::Unbound,
            )),
        }
    }

    /// Why `live` may no longer be in its event.
    fn event_problem(
        events: &EventsFile,
        event: &str,
        user: &str,
    ) -> Option<(&'static str, Option<RefusalCode>)> {
        let Some(ev) = events.get(event) else {
            return Some(("the event was deleted", None));
        };
        if ev.state != EventState::Open {
            Some(("the event was closed", None))
        } else if ev.is_banned(user) {
            Some(("you were kicked from the event", Some(RefusalCode::Kicked)))
        } else if ev.member(user).is_none() {
            Some(("you were removed from the event", None))
        } else {
            None
        }
    }

    /// Brings connections up to date with the store: those in `changed` events (all when
    /// `None`) and every connection's account. Closes what may no longer be there, then pushes
    /// the rest their structure and roster, or a new `events` list while choosing.
    fn sync(
        &mut self,
        events: &EventsFile,
        users: &UsersFile,
        changed: Option<&BTreeSet<String>>,
        now: i64,
    ) {
        let touched = |e: &str| changed.is_none_or(|c| c.contains(e));
        let mut closing = Vec::new();
        for (conn, live) in &mut self.live {
            if let Some((reason, code)) = Self::account_problem(live, users) {
                closing.push((*conn, reason, Some(code)));
                continue;
            }
            if let Some(b) = users.by_id(&live.user).and_then(|u| u.binding_live(now)) {
                live.bound_until = b.expires_ms;
            }
            if let Some(e) = live.event.as_deref().filter(|e| touched(e))
                && let Some((reason, code)) = Self::event_problem(events, e, &live.user)
            {
                closing.push((*conn, reason, code));
            }
        }
        for (conn, reason, code) in closing {
            self.close(conn, reason, code);
        }
        let ending: Vec<(u64, &'static str)> = self
            .watchers
            .iter()
            .filter_map(|(id, w)| {
                let problem = user_problem(users, &w.user).map(|(r, _)| r).or_else(|| {
                    touched(&w.event)
                        .then(|| Self::event_problem(events, &w.event, &w.user).map(|(r, _)| r))
                        .flatten()
                });
                problem.map(|r| (*id, r))
            })
            .collect();
        for (id, reason) in ending {
            self.end_watch(id, Some(reason));
        }

        let attached: BTreeSet<String> = self
            .live
            .values()
            .filter_map(|l| l.event.clone())
            .chain(self.watchers.values().map(|w| w.event.clone()))
            .collect();
        self.views.retain(|e, _| attached.contains(e));
        let stale: Vec<&String> = attached
            .iter()
            .filter(|e| touched(e) || !self.views.contains_key(*e))
            .collect();
        for id in stale {
            if let Some(ev) = events.get(id) {
                self.views.insert(id.clone(), view_of(ev, users));
            }
        }
        let views = &self.views;
        self.reports
            .retain(|(e, u), _| views.get(e).is_some_and(|v| v.structure.is_member(u)));
        self.ships.retain(|(e, u), _| {
            views
                .get(e)
                .and_then(|v| v.structure.unit(u))
                .is_some_and(|u| u.kind == UnitKind::Ship)
        });

        let keys = self.live_keys(users, now);
        let mut lines: Vec<(u64, Vec<u8>)> = Vec::new();
        for (conn, live) in &mut self.live {
            match live.event.clone() {
                None => {
                    let offered = choices(events, &live.user);
                    if offered != live.offered {
                        lines.push((
                            *conn,
                            Message::Events {
                                events: offered.clone(),
                            }
                            .encode(),
                        ));
                        live.offered = offered;
                    }
                }
                Some(e) => {
                    let Some(view) = self.views.get(&e).filter(|_| touched(&e)) else {
                        continue;
                    };
                    let push = vec![
                        Message::Structure {
                            structure: view.structure.view_for(&live.user),
                        }
                        .encode(),
                        fleet::roster(&view.structure, &live.user, users, |m| {
                            keys.get(&(e.clone(), m.to_owned())).copied()
                        })
                        .encode(),
                    ];
                    if push != live.pushed {
                        lines.extend(push.iter().map(|l| (*conn, l.clone())));
                        live.pushed = push;
                    }
                }
            }
        }
        for (conn, line) in lines {
            self.push(conn, line);
        }
        let views = &self.views;
        for w in self.watchers.values_mut() {
            let Some(view) = views.get(&w.event).filter(|_| touched(&w.event)) else {
                continue;
            };
            let structure = json!({ "structure": view.structure.view_for(&w.user) }).to_string();
            if structure != w.structure {
                // A new view of rights: everything again, so nothing out of view lingers.
                w.snapshot_due = true;
                continue;
            }
            let roster = roster_json(view, &w.event, &w.user, users, &keys).to_string();
            if roster != w.roster {
                w.roster.clone_from(&roster);
                w.queue(LiveLine {
                    event: "roster",
                    data: roster,
                });
            }
        }
        self.ask_in(touched, now);
    }

    /// Removes a stream, telling it `reason` when there is one; returns its event.
    fn end_watch(&mut self, id: u64, reason: Option<&str>) -> Option<String> {
        let w = self.watchers.remove(&id)?;
        if let Some(reason) = reason {
            let _ = w.kill.send(Some(reason.to_owned()));
        }
        Some(w.event)
    }

    /// What stream `id` sends now: a snapshot when one is due, else the queued lines, the
    /// latest card of each member, and the roll-ups when they changed. `None` once it is gone.
    fn flush(&mut self, id: u64, users: &UsersFile, now: i64) -> Option<Flushed> {
        let w = self.watchers.get(&id)?;
        let Some(view) = self.views.get(&w.event) else {
            return Some(Flushed::default());
        };
        let (event, user) = (w.event.clone(), w.user.clone());
        if w.snapshot_due {
            let keys = self.live_keys(users, now);
            let structure = json!({ "structure": view.structure.view_for(&user) });
            let roster = roster_json(view, &event, &user, users, &keys);
            let rollups = rollups_json(view, &self.reports, &event, &user, now);
            let sub = w.subscription.as_ref();
            let mut cards: Vec<Value> = self
                .reports
                .iter()
                .filter(|((e, m), _)| *e == event && view.structure.can_see_card(&user, m))
                .map(|(_, r)| card_json(&card_for(&r.card, sub), r.at, now))
                .collect();
            cards.extend(
                self.ships
                    .iter()
                    .filter(|((e, _), _)| *e == event)
                    .filter_map(|((_, unit), ship)| {
                        let card = ship.sent.as_ref()?;
                        fleet::ship_audience(&view.structure, unit, card)
                            .contains(&user)
                            .then(|| card_json(&card_for(card, sub), now, now))
                    }),
            );
            let count = cards.len();
            let snapshot = json!({
                "stream": id.to_string(),
                "member": user,
                "event": {
                    "id": event,
                    "name": view.structure.event.name,
                    "state": view.structure.event.state,
                    "startMs": view.start_ms,
                    "endMs": if view.always_on { now + events::ALWAYS_ON_AHEAD_MS } else { view.end_ms },
                    "alwaysOn": view.always_on,
                },
                "structure": structure["structure"],
                "you": roster["you"],
                "roster": roster["roster"],
                "rollups": rollups["rollups"],
                "cards": cards,
            });
            let w = self.watchers.get_mut(&id)?;
            w.structure = structure.to_string();
            w.roster = roster.to_string();
            w.rollups = rollups.to_string();
            w.rollups_ms = now;
            w.queue.clear();
            w.pending.clear();
            w.snapshot_due = false;
            return Some(Flushed {
                lines: vec![LiveLine {
                    event: "snapshot",
                    data: snapshot.to_string(),
                }],
                cards: count,
                snapshot: true,
            });
        }
        let rollups = (!w.pending.is_empty() || now - w.rollups_ms >= 1000)
            .then(|| rollups_json(view, &self.reports, &event, &user, now).to_string());
        let w = self.watchers.get_mut(&id)?;
        let mut lines = std::mem::take(&mut w.queue);
        let cards = std::mem::take(&mut w.pending);
        lines.extend(cards.values().map(|(card, at)| LiveLine {
            event: "card",
            data: card_json(card, *at, now).to_string(),
        }));
        if let Some(rollups) = rollups {
            w.rollups_ms = now;
            if rollups != w.rollups {
                w.rollups.clone_from(&rollups);
                lines.push(LiveLine {
                    event: "rollup",
                    data: rollups,
                });
            }
        }
        Some(Flushed {
            lines,
            cards: cards.len(),
            snapshot: false,
        })
    }

    /// Marks the senders attached to the events `pick` names for asking again, then asks.
    fn ask_in(&mut self, pick: impl Fn(&str) -> bool, now: i64) {
        for live in self.live.values_mut() {
            if live.event.as_deref().is_some_and(&pick) {
                live.ask_due = true;
            }
        }
        self.ask(now);
    }

    /// What the viewers of `live`'s card want of it: fleet-proto's card audience, the member
    /// included (its ship card and its own app's view of its card come from what it sends).
    fn wanted_of(&self, live: &Live) -> Option<Subscription> {
        let event = live.event.as_deref()?;
        let audience = self.views.get(event)?.structure.card_audience(&live.user);
        let watchers = self
            .watchers
            .values()
            .filter(|w| w.event == event && audience.contains(&w.user))
            .map(|w| w.subscription.as_ref());
        Some(fleet::wanted(
            self.live
                .values()
                .filter(|v| v.event.as_deref() == Some(event) && audience.contains(&v.user))
                .map(|v| v.subscription.as_ref())
                .chain(watchers),
        ))
    }

    /// Sends each due sender a `subscribe` when what its viewers want differs from what it
    /// sends now, at most once per [`ASK_GAP_MS`]; one that cannot be sent yet stays due.
    fn ask(&mut self, now: i64) {
        let every = fleet::every_card_field();
        for conn in self.conns_of(|l| l.ask_due) {
            let wanted = self.live.get(&conn).and_then(|l| self.wanted_of(l));
            let Some(live) = self.live.get_mut(&conn) else {
                continue;
            };
            let Some(wanted) = wanted.filter(|w| live.asked.as_ref().unwrap_or(&every) != w) else {
                live.ask_due = false;
                continue;
            };
            if now - live.asked_ms < ASK_GAP_MS {
                continue;
            }
            let line = Message::Subscribe {
                subscription: wanted.clone(),
            }
            .encode();
            if live.outbox.try_send(line).is_ok() {
                live.asked = Some(wanted);
                live.asked_ms = now;
                live.ask_due = false;
            }
        }
    }

    /// A viewer's `subscribe`: kept for its cards, and the senders of its event asked again.
    fn subscribe(&mut self, conn: u64, subscription: Subscription, now: i64) {
        let Some(live) = self.live.get_mut(&conn) else {
            return;
        };
        live.subscription = Some(subscription);
        if let Some(event) = live.event.clone() {
            self.ask_in(|e| e == event, now);
        }
    }

    /// Queues `card` for the connections in `event` whose user is in `audience`, but not
    /// `except`, and for the event's streams whose user is in `audience`, `except` included;
    /// returns how many were dropped for a full outbox.
    fn deliver(
        &mut self,
        event: &str,
        audience: &BTreeSet<String>,
        except: Option<&str>,
        card: &Card,
        now: i64,
    ) -> usize {
        for w in self.watchers.values_mut() {
            if w.event != event || !audience.contains(&w.user) || w.snapshot_due {
                continue;
            }
            let card = card_for(card, w.subscription.as_ref());
            if w.pending.insert(card.member.clone(), (card, now)).is_some() {
                self.stream_dropped += 1;
            }
        }
        let mut dropped = 0;
        for live in self.live.values() {
            let here = live.event.as_deref() == Some(event)
                && audience.contains(&live.user)
                && except != Some(live.user.as_str());
            if !here {
                continue;
            }
            let line = Message::Card {
                card: card_for(card, live.subscription.as_ref()),
            }
            .encode();
            if live.outbox.try_send(line).is_err() {
                dropped += 1;
            }
        }
        dropped
    }

    /// Rebuilds the ship card of `unit` in `event` and sends it when it says something new:
    /// another source or state, a fresh report from its source (`from`), or a new age.
    fn ship_update(&mut self, event: &str, unit: &str, now: i64, from: Option<&str>) -> usize {
        let Some(view) = self.views.get(event) else {
            return 0;
        };
        let Some(ship) = view
            .structure
            .unit(unit)
            .filter(|u| u.kind == UnitKind::Ship)
        else {
            return 0;
        };
        let age = |at: i64| u64::try_from(now - at).unwrap_or(0);
        let reports: Vec<(&Card, u64)> = ship
            .seats
            .iter()
            .filter_map(|s| {
                self.reports
                    .get(&(event.to_owned(), s.member.clone()))
                    .map(|r| (&r.card, age(r.at)))
            })
            .collect();
        let key = (event.to_owned(), unit.to_owned());
        let state = self.ships.get(&key);
        let last = state
            .and_then(|s| s.live.as_ref())
            .map(|(c, at)| (c, age(*at)));
        let Some(card) = fleet_proto::ship_card(&view.structure, unit, &reports, last) else {
            return 0;
        };
        let source = card.source.as_ref();
        let kind = source.map(|s| s.kind);
        let live_source = matches!(
            kind,
            Some(SourceKind::Pilot | SourceKind::Copilot | SourceKind::StandingIn)
        );
        let sent = state
            .and_then(|s| s.sent.as_ref())
            .and_then(|c| c.source.as_ref());
        let fresh = match (sent, source) {
            (None, _) | (_, None) => true,
            (Some(was), Some(now)) => {
                was.kind != now.kind
                    || was.member != now.member
                    || (live_source && from.is_some() && from == now.member.as_deref())
                    || was.age_ms.map(|a| a / 1000) != now.age_ms.map(|a| a / 1000)
            }
        };
        let audience = fleet::ship_audience(&view.structure, unit, &card);
        let entry = self.ships.entry(key).or_default();
        if live_source {
            entry.live = Some((card.clone(), now));
        }
        if !fresh {
            return 0;
        }
        entry.sent = Some(card.clone());
        debug_assert_eq!(card.member, ship_card_id(unit));
        self.deliver(event, &audience, None, &card, now)
    }

    /// Ages every ship card, and closes connections whose binding has ended; returns the
    /// events those were in.
    fn tick(&mut self, now: i64) -> (BTreeSet<String>, usize) {
        let expired = self.conns_of(|l| now >= l.bound_until);
        let mut left = BTreeSet::new();
        for conn in expired {
            if let Some(e) = self.close(
                conn,
                "the connection code's 12 hours are over",
                Some(RefusalCode::TokenExpired),
            ) {
                left.insert(e);
            }
        }
        let ships: Vec<EventUnit> = self.ships.keys().cloned().collect();
        let mut dropped = 0;
        for (event, unit) in ships {
            dropped += self.ship_update(&event, &unit, now, None);
        }
        self.ask(now);
        (left, dropped)
    }
}

fn view_of(event: &events::Event, users: &UsersFile) -> View {
    View {
        structure: event.structure(),
        start_ms: if event.always_on {
            event.created_ms
        } else {
            event.start_ms
        },
        end_ms: event.end_ms(),
        always_on: event.always_on,
        handles: event
            .members
            .iter()
            .filter_map(|m| Some((m.user.clone(), users.by_id(&m.user)?.handle.clone())))
            .collect(),
    }
}

/// Where a connection goes after `connect`.
enum Pick {
    Attach(String),
    Offer(Vec<EventChoice>),
}

pub struct Relay {
    pub config: Config,
    identity: Identity,
    pub clock: Clock,
    pub store: Store,
    pub metrics: Metrics,
    issuer: Mutex<Issuer>,
    auth: Mutex<Auth>,
    events: Mutex<EventsFile>,
    fleet: Mutex<Fleet>,
    layouts: Mutex<Layouts>,
    templates: Mutex<TemplatesFile>,
    next_conn: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One line from the peer and its length, or `None` at a clean end. Cancel-safe: a part line
/// stays in `buf` for the next call.
async fn read_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> Result<Option<(Message, usize)>, ConnError> {
    let room = (MAX_FRAME_BYTES + 2).saturating_sub(buf.len()) as u64;
    (&mut *reader).take(room).read_until(b'\n', buf).await?;
    if buf.last() != Some(&b'\n') {
        if buf.len() > MAX_FRAME_BYTES {
            return Err(FrameError::TooLong.into());
        }
        if buf.is_empty() {
            return Ok(None);
        }
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
    }
    let len = buf.len();
    let line = Message::decode(buf);
    buf.clear();
    Ok(Some((line?, len)))
}

/// The next message of the handshake, within [`HANDSHAKE_TIMEOUT`].
async fn handshake_message<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> Result<Message, ConnError> {
    match timeout(HANDSHAKE_TIMEOUT, read_line(reader, buf)).await {
        Ok(Ok(Some((m, _)))) => Ok(m),
        Ok(Ok(None)) => Err(refuse("closed during the handshake")),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(refuse("handshake timed out")),
    }
}

async fn write_line<W: AsyncWrite + Unpin>(writer: &mut W, line: &[u8]) -> io::Result<()> {
    writer.write_all(line).await?;
    writer.flush().await
}

// Lock order, everywhere: events, then auth, then fleet; layouts are never held with fleet.
impl Relay {
    /// The relay over an opened data folder, reading its accounts and events (migrating them
    /// from before accounts on the first start after the update).
    pub fn new(config: Config, identity: Identity, store: Store) -> io::Result<Arc<Self>> {
        let users = users::load(&store)?;
        let events = events::load(&store)?;
        let layouts = layouts::load(&store)?;
        let templates = templates::load(&store)?;
        let signups_per_hour = config.signups_per_hour;
        Ok(Arc::new(Self {
            config,
            identity,
            clock: Clock::default(),
            store,
            metrics: Metrics::default(),
            issuer: Mutex::default(),
            auth: Mutex::new(Auth::new(users, signups_per_hour)),
            events: Mutex::new(events),
            fleet: Mutex::new(Fleet {
                live: HashMap::new(),
                watchers: HashMap::new(),
                stream_dropped: 0,
                views: HashMap::new(),
                reports: HashMap::new(),
                ships: HashMap::new(),
                failures: Failures::new(CONNECT_FAILURES, CONNECT_WINDOW_MS),
            }),
            layouts: Mutex::new(layouts),
            templates: Mutex::new(templates),
            next_conn: AtomicU64::new(1),
        }))
    }

    pub fn public_key(&self) -> PublicKey {
        self.identity.public()
    }

    pub fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    pub fn auth(&self) -> MutexGuard<'_, Auth> {
        lock(&self.auth)
    }

    /// The fleet port's connections, for reading only.
    pub fn fleet(&self) -> MutexGuard<'_, Fleet> {
        lock(&self.fleet)
    }

    /// The hosted events, for reading only; changes go through [`Relay::update_events`].
    pub fn events(&self) -> MutexGuard<'_, EventsFile> {
        lock(&self.events)
    }

    /// Brings the fleet port up to date with the store, for `changed` events or all of them.
    fn sync(&self, changed: Option<&BTreeSet<String>>) {
        let events = self.events();
        let auth = self.auth();
        let now = self.now_ms();
        self.fleet().sync(&events, &auth.file, changed, now);
    }

    /// Changes the accounts with `f` and saves them; on an error nothing changes. The fleet
    /// port follows: handles, revocations and bindings reach the live connections.
    pub fn update_users<R>(
        &self,
        f: impl FnOnce(&mut Auth) -> Result<R, String>,
    ) -> Result<R, String> {
        let mut auth = self.auth();
        let before = auth.file.clone();
        let result = f(&mut auth);
        if result.is_err() {
            auth.file = before;
            return result;
        }
        if auth.file == before {
            return result;
        }
        if let Err(e) = self.store.write(USERS_FILE, &auth.file) {
            auth.file = before;
            tracing::error!("cannot save {USERS_FILE}: {e}");
            return Err("The change could not be saved.".to_owned());
        }
        drop(auth);
        self.sync(None);
        self.prune_layouts();
        result
    }

    /// Changes the hosted events with `f` and saves them; on an error nothing changes. Then
    /// brings the connections of every event that changed up to date.
    pub fn update_events<R>(
        &self,
        f: impl FnOnce(&mut EventsFile) -> Result<R, String>,
    ) -> Result<R, String> {
        let mut events = self.events();
        let mut next = events.clone();
        let result = f(&mut next)?;
        if next == *events {
            return Ok(result);
        }
        if let Err(e) = self.store.write(EVENTS_FILE, &next) {
            tracing::error!("cannot save {EVENTS_FILE}: {e}");
            return Err("The change could not be saved.".to_owned());
        }
        let changed: BTreeSet<String> = events
            .events
            .iter()
            .chain(&next.events)
            .filter(|e| events.get(&e.id) != next.get(&e.id))
            .map(|e| e.id.clone())
            .collect();
        *events = next;
        drop(events);
        self.sync(Some(&changed));
        self.prune_layouts();
        Ok(result)
    }

    /// Drops the account's live fleet connection, if any, after its binding was cleared
    /// (unbind, new connection code, reset, revoke, delete, kick).
    pub fn unbind(&self, user: &str) {
        let revoked = self.auth().file.by_id(user).is_none_or(|u| u.revoked);
        let left: BTreeSet<String> = {
            let mut fleet = self.fleet();
            let conns = fleet.conns_of(|l| l.user == user);
            conns
                .into_iter()
                .filter_map(|c| {
                    if revoked {
                        fleet.close(c, "the account is disabled", Some(RefusalCode::Revoked))
                    } else {
                        fleet.close(
                            c,
                            "this Hardpoint was unbound from the account",
                            Some(RefusalCode::Unbound),
                        )
                    }
                })
                .collect()
        };
        if !left.is_empty() {
            self.sync(Some(&left));
        }
    }

    /// The event templates, for reading only; changes go through [`Relay::update_templates`].
    pub fn templates(&self) -> MutexGuard<'_, TemplatesFile> {
        lock(&self.templates)
    }

    /// Changes the templates with `f` and saves them; on an error nothing changes. Never held
    /// with another lock.
    pub fn update_templates<R>(
        &self,
        f: impl FnOnce(&mut TemplatesFile) -> Result<R, String>,
    ) -> Result<R, String> {
        let mut templates = self.templates();
        let mut next = templates.clone();
        let result = f(&mut next)?;
        if next == *templates {
            return Ok(result);
        }
        if let Err(e) = self.store.write(TEMPLATES_FILE, &next) {
            tracing::error!("cannot save {TEMPLATES_FILE}: {e}");
            return Err("The change could not be saved.".to_owned());
        }
        *templates = next;
        Ok(result)
    }

    /// Makes the next occurrence of every repeating event that has ended; returns their ids.
    pub fn repeat_due(&self) -> Vec<String> {
        let now = self.now_ms();
        if !self.events().repeat_pending(now) {
            return Vec::new();
        }
        let made = self
            .update_events(|file| file.repeat_due(now))
            .unwrap_or_else(|e| {
                tracing::error!("cannot make the next occurrence of a repeating event: {e}");
                Vec::new()
            });
        if !made.is_empty() {
            tracing::info!("made {} next occurrences of repeating events", made.len());
        }
        made
    }

    /// Deletes the events that ended `ended_event_days` or more ago, with all their data. A
    /// repeating event gets its next occurrence first, so a long stop does not end its series.
    pub fn clear_ended(&self) -> Vec<String> {
        self.repeat_due();
        let now = self.now_ms();
        let days = self.config.ended_event_days;
        let keep = i64::from(days) * crate::clock::DAY_MS;
        let gone = self
            .update_events(|file| Ok(file.clear_ended(now, keep)))
            .unwrap_or_default();
        if !gone.is_empty() {
            tracing::info!(
                "cleared {} events that ended {days} or more days ago",
                gone.len()
            );
        }
        gone
    }

    /// Makes due occurrences of repeating events, ages ship cards, ends connections whose
    /// binding is over, and ends streams that may no longer be open.
    pub fn tick(&self) {
        self.repeat_due();
        self.check_watchers();
        let (left, dropped) = self.fleet().tick(self.now_ms());
        self.metrics
            .cards_dropped
            .fetch_add(dropped as u64, Ordering::Relaxed);
        if !left.is_empty() {
            self.sync(Some(&left));
        }
    }

    /// Checks every stream's session (touching it, so watching counts as activity), account and
    /// event, and ends those that fail with the reason.
    fn check_watchers(&self) {
        let events = self.events();
        let mut auth = self.auth();
        let now = self.now_ms();
        let mut fleet = self.fleet();
        let open: Vec<(u64, String, String, String)> = fleet
            .watchers
            .iter()
            .map(|(id, w)| (*id, w.user.clone(), w.event.clone(), w.session.clone()))
            .collect();
        let mut left = BTreeSet::new();
        for (id, user, event, session) in open {
            let problem = user_problem(&auth.file, &user)
                .map(|(r, _)| r)
                .or_else(|| match auth.session(&session, now) {
                    Some((u, false)) if u.id == user => None,
                    _ => Some("you were signed out"),
                })
                .or_else(|| Fleet::event_problem(&events, &event, &user).map(|(r, _)| r));
            if let Some(reason) = problem {
                left.extend(fleet.end_watch(id, Some(reason)));
            }
        }
        if !left.is_empty() {
            fleet.ask_in(|e| left.contains(e), now);
        }
    }

    /// Opens a Live page stream of `event` for `user`, signed in with `session` from
    /// `address`. Returns its id and the switch that tells it why it was closed.
    pub fn watch(
        &self,
        event: &str,
        user: &str,
        session: &str,
        address: &str,
    ) -> Result<(u64, watch::Receiver<Option<String>>), WatchRefusal> {
        let events = self.events();
        let auth = self.auth();
        let now = self.now_ms();
        let mut fleet = self.fleet();
        let refused = |why| {
            add(&self.metrics.streams_refused);
            Err(why)
        };
        let Some(ev) = events.get(event) else {
            return refused(WatchRefusal::NoSuchEvent);
        };
        if !attachable(ev, user) {
            return refused(WatchRefusal::NotAttachable);
        }
        let count = |f: &dyn Fn(&Watcher) -> bool| fleet.watchers.values().filter(|w| f(w)).count();
        if fleet.watchers.len() >= self.config.live_streams
            || count(&|w| w.user == user) >= STREAMS_PER_ACCOUNT
            || count(&|w| w.address == address) >= STREAMS_PER_ADDRESS
        {
            return refused(WatchRefusal::TooMany);
        }
        let id = self.next_conn.fetch_add(1, Ordering::Relaxed);
        let (kill, killed) = watch::channel(None);
        fleet.watchers.insert(
            id,
            Watcher {
                user: user.to_owned(),
                event: event.to_owned(),
                session: session.to_owned(),
                address: address.to_owned(),
                subscription: None,
                subscribes: Bucket::new(SUBSCRIBE_BURST, SUBSCRIBES_PER_SEC, now),
                queue: Vec::new(),
                pending: BTreeMap::new(),
                snapshot_due: true,
                structure: String::new(),
                roster: String::new(),
                rollups: String::new(),
                rollups_ms: now,
                kill,
            },
        );
        fleet.sync(
            &events,
            &auth.file,
            Some(&BTreeSet::from([event.to_owned()])),
            now,
        );
        add(&self.metrics.streams_total);
        add(&self.metrics.streams_open);
        Ok((id, killed))
    }

    /// Ends stream `id` when its page goes; the event's senders are asked again without it.
    pub fn unwatch(&self, id: u64) {
        let now = self.now_ms();
        let mut fleet = self.fleet();
        if let Some(event) = fleet.end_watch(id, None) {
            fleet.ask_in(|e| e == event, now);
        }
        drop(fleet);
        self.metrics.streams_open.fetch_sub(1, Ordering::Relaxed);
    }

    /// What stream `id` sends now; `None` once it is gone.
    pub fn flush_watch(&self, id: u64) -> Option<Vec<LiveLine>> {
        let auth = self.auth();
        let mut fleet = self.fleet();
        let flushed = fleet.flush(id, &auth.file, self.now_ms());
        let dropped = std::mem::take(&mut fleet.stream_dropped);
        drop(fleet);
        drop(auth);
        self.metrics
            .stream_cards_dropped
            .fetch_add(dropped, Ordering::Relaxed);
        let flushed = flushed?;
        self.metrics
            .stream_cards
            .fetch_add(flushed.cards as u64, Ordering::Relaxed);
        if flushed.snapshot {
            add(&self.metrics.stream_snapshots);
        }
        Some(flushed.lines)
    }

    /// Sets the subscription of `user`'s streams of `event` on `session`: stream `stream`
    /// only when named. The event's senders are asked again.
    pub fn subscribe_watch(
        &self,
        event: &str,
        user: &str,
        session: &str,
        stream: Option<u64>,
        subscription: &Subscription,
    ) -> Result<(), SubscribeRefusal> {
        let now = self.now_ms();
        let mut fleet = self.fleet();
        let mine: Vec<u64> = fleet
            .watchers
            .iter()
            .filter(|(id, w)| {
                w.event == event
                    && w.user == user
                    && w.session == session
                    && stream.is_none_or(|s| s == **id)
            })
            .map(|(id, _)| *id)
            .collect();
        if mine.is_empty() {
            return Err(SubscribeRefusal::NoStream);
        }
        for id in mine {
            let Some(w) = fleet.watchers.get_mut(&id) else {
                continue;
            };
            if !w.subscribes.take(now) {
                return Err(SubscribeRefusal::TooFast);
            }
            w.subscription = Some(subscription.clone());
        }
        fleet.ask_in(|e| e == event, now);
        Ok(())
    }

    /// The saved layouts, for reading only; changes go through [`Relay::save_layout`].
    pub fn layouts(&self) -> MutexGuard<'_, Layouts> {
        lock(&self.layouts)
    }

    /// Saves `layout` (or clears it, with `None`) as `user`'s own for `event`, or as the event
    /// default when `user` is `None`, written to its own file at once.
    pub fn save_layout(
        &self,
        event: &str,
        user: Option<&str>,
        by: &str,
        layout: Option<Layout>,
    ) -> Result<(), SaveRefusal> {
        let now = self.now_ms();
        let mut layouts = self.layouts();
        if !layouts.may_save(by, now) {
            return Err(SaveRefusal::TooFast);
        }
        let mut next = layouts.file.clone();
        if !next.set(event, user, by, layout, now) {
            return Ok(());
        }
        if let Err(e) = self.store.write(LAYOUTS_FILE, &next) {
            tracing::error!("cannot save {LAYOUTS_FILE}: {e}");
            return Err(SaveRefusal::NotWritten);
        }
        layouts.file = next;
        Ok(())
    }

    /// Deletes the layouts of events that are gone, and of accounts no longer in their event.
    fn prune_layouts(&self) {
        let events = self.events();
        let auth = self.auth();
        let mut layouts = self.layouts();
        let mut next = layouts.file.clone();
        let changed = next.retain(|event, user| {
            events.get(event).is_some_and(|e| {
                user.is_none_or(|u| auth.file.by_id(u).is_some() && e.member(u).is_some())
            })
        });
        if !changed {
            return;
        }
        match self.store.write(LAYOUTS_FILE, &next) {
            Ok(()) => layouts.file = next,
            Err(e) => tracing::error!("cannot save {LAYOUTS_FILE}: {e}"),
        }
    }

    /// Accepts fleet connections until the task is dropped.
    pub async fn serve(self: Arc<Self>, listener: TcpListener, tls: TlsAcceptor) -> io::Result<()> {
        let ticker = self.clone();
        let ticks = tokio::spawn(async move {
            let mut every = tokio::time::interval(TICK);
            loop {
                every.tick().await;
                ticker.tick();
            }
        });
        let _stop_ticks = AbortOnDrop(ticks);
        loop {
            let (tcp, peer) = match listener.accept().await {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!("fleet accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let relay = self.clone();
            let tls = tls.clone();
            tokio::spawn(async move {
                match timeout(HANDSHAKE_TIMEOUT, tls.accept(tcp)).await {
                    Ok(Ok(stream)) => match Binding::export(stream.get_ref().1) {
                        Ok(binding) => relay.handle(stream, peer.ip(), binding).await,
                        Err(e) => tracing::warn!("no TLS exporter value: {e}"),
                    },
                    Ok(Err(e)) => tracing::debug!("TLS handshake failed: {e}"),
                    Err(_) => tracing::debug!("TLS handshake timed out"),
                }
            });
        }
    }

    /// One fleet connection, over a stream past its TLS handshake, with that session's
    /// exporter value.
    pub async fn handle<S: AsyncRead + AsyncWrite + Unpin>(
        self: &Arc<Self>,
        stream: S,
        peer: IpAddr,
        binding: Binding,
    ) {
        add(&self.metrics.connections_total);
        add(&self.metrics.connections_open);
        let (reader, mut writer) = split(stream);
        let mut reader = BufReader::new(reader);
        let mut welcomed = false;
        let conn = self.next_conn.fetch_add(1, Ordering::Relaxed);
        let result = self
            .session(conn, peer, binding, &mut reader, &mut writer, &mut welcomed)
            .await;
        let left = self.fleet().close(conn, "", None);
        if let Some(event) = left {
            self.sync(Some(&BTreeSet::from([event])));
        }
        if !welcomed {
            add(&self.metrics.handshakes_refused);
        }
        match result {
            Ok(()) => {}
            Err(ConnError::Refused(reason, code)) => {
                tracing::debug!("connection refused: {reason}");
                let _ = write_line(&mut writer, &Message::Refused { reason, code }.encode()).await;
            }
            Err(e) => tracing::debug!("connection ended: {e}"),
        }
        let _ = writer.shutdown().await;
        self.metrics
            .connections_open
            .fetch_sub(1, Ordering::Relaxed);
    }

    async fn handshake<R, W>(
        &self,
        reader: &mut R,
        writer: &mut W,
        buf: &mut Vec<u8>,
        binding: &Binding,
    ) -> Result<PublicKey, ConnError>
    where
        R: AsyncBufRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let Message::ClientHello { hello, key, nonce } = handshake_message(reader, buf).await?
        else {
            return Err(refuse("expected clientHello"));
        };
        let ours = Hello::new(SOFTWARE, CAPABILITIES);
        ours.check(&hello).map_err(|e| refuse(e.to_string()))?;
        // No fallback: an unbound handshake could be relayed by a man in the middle.
        if !hello.has(capability::TLS_BINDING) {
            return Err(refuse(BINDING_REQUIRED));
        }
        let (challenge, proof) = lock(&self.issuer)
            .issue(&self.identity, &key, &nonce, binding, now_ms())
            .map_err(|e| refuse(e.to_string()))?;
        let server_hello = Message::ServerHello {
            hello: ours.clone(),
            server: self.config.server_name.clone(),
            key: self.identity.public(),
            challenge,
            proof,
        };
        write_line(writer, &server_hello.encode()).await?;

        let Message::ClientProof { proof } = handshake_message(reader, buf).await? else {
            return Err(refuse("expected clientProof"));
        };
        lock(&self.issuer)
            .accept(
                &self.identity.public(),
                &key,
                &nonce,
                &challenge,
                &proof,
                binding,
                now_ms(),
            )
            .map_err(|e| refuse(e.to_string()))?;
        // No event yet: `connect` picks it.
        let welcome = Message::Welcome {
            event: String::new(),
            capabilities: ours.common(&hello),
        };
        write_line(writer, &welcome.encode()).await?;
        Ok(key)
    }

    /// The id of the account a `connect` names, checked but not yet changed.
    fn resolve(&self, key: &PublicKey, token: Option<&str>, now: i64) -> Result<String, ConnError> {
        let auth = self.auth();
        let Some(token) = token else {
            let user = auth.file.bound_to(key).ok_or_else(|| {
                refuse_with(
                    RefusalCode::Unbound,
                    "this Hardpoint is not bound to a CIC account",
                )
            })?;
            if user.revoked {
                return Err(refuse_with(RefusalCode::Revoked, "the account is disabled"));
            }
            if user.binding_live(now).is_none() {
                return Err(refuse_with(
                    RefusalCode::TokenExpired,
                    "the connection code's 12 hours are over",
                ));
            }
            return Ok(user.id.clone());
        };
        let user = auth.file.by_connect_token(token).ok_or_else(|| {
            refuse_with(
                RefusalCode::TokenUnknown,
                "the connection code is not valid",
            )
        })?;
        let code = user.hardpoint.connect.as_ref().ok_or_else(|| {
            refuse_with(
                RefusalCode::TokenUnknown,
                "the connection code is not valid",
            )
        })?;
        if user.revoked {
            Err(refuse_with(RefusalCode::Revoked, "the account is disabled"))
        } else if code.spent_ms.is_some() {
            Err(refuse_with(
                RefusalCode::TokenSpent,
                "the connection code was used already",
            ))
        } else if now >= code.expires_ms {
            Err(refuse_with(
                RefusalCode::TokenExpired,
                "the connection code has expired",
            ))
        } else {
            Ok(user.id.clone())
        }
    }

    /// The event a resolved `connect` goes to, or the list to choose from. `wanted` is the
    /// event the client names (on a reconnect, the one it was in); one it may not attach to
    /// is ignored.
    fn pick(&self, user: &str, wanted: Option<&str>) -> Result<Pick, ConnError> {
        let events = self.events();
        if let Some(w) = wanted
            && events.get(w).is_some_and(|e| attachable(e, user))
        {
            return Ok(Pick::Attach(w.to_owned()));
        }
        let offered = choices(&events, user);
        if let [one] = offered.as_slice() {
            return Ok(Pick::Attach(one.id.clone()));
        }
        let kicked = events
            .events
            .iter()
            .any(|e| e.state == EventState::Open && e.is_banned(user));
        if offered.is_empty() && kicked {
            return Err(refuse_with(
                RefusalCode::Kicked,
                "you were kicked from the event",
            ));
        }
        Ok(Pick::Offer(offered))
    }

    /// Spends `token`, binding `key` to its account until the token's expiry.
    /// Any other account bound to this key loses that binding: a key is one account's.
    fn spend(&self, key: PublicKey, token: &str, now: i64) -> Result<(), ConnError> {
        self.update_users(|auth| {
            let users = &mut auth.file.users;
            let at = users
                .iter()
                .position(|u| {
                    u.hardpoint
                        .connect
                        .as_ref()
                        .is_some_and(|c| c.matches(token) && c.spent_ms.is_none())
                })
                .ok_or("spent")?;
            for (i, other) in users.iter_mut().enumerate() {
                if i != at
                    && other
                        .hardpoint
                        .binding
                        .as_ref()
                        .is_some_and(|b| b.key == key)
                {
                    other.hardpoint.binding = None;
                }
            }
            let hardpoint = &mut users[at].hardpoint;
            let code = hardpoint.connect.as_mut().ok_or("spent")?;
            code.spent_ms = Some(now);
            hardpoint.binding = Some(users::Binding {
                key,
                bound_ms: now,
                expires_ms: code.expires_ms,
            });
            Ok(())
        })
        .map_err(|_| {
            refuse_with(
                RefusalCode::TokenSpent,
                "the connection code was used already",
            )
        })
    }

    /// Handles `connect`: binds or reattaches, closes the account's other connection, and
    /// attaches to an event or offers the list.
    fn connect(
        &self,
        conn: u64,
        key: PublicKey,
        peer: IpAddr,
        token: Option<&str>,
        wanted: Option<&str>,
    ) -> Result<Attached, ConnError> {
        let now = self.now_ms();
        let address = peer.to_string();
        if self.fleet().failures.blocked(&address, now) {
            add(&self.metrics.joins_refused);
            return Err(refuse("too many connection attempts; try again later"));
        }
        let outcome = self.resolve(&key, token, now).and_then(|user| {
            let pick = self.pick(&user, wanted)?;
            if let Some(token) = token {
                self.spend(key, token, now)?;
            }
            Ok((user, pick))
        });
        let (user, pick) = match outcome {
            Ok(o) => o,
            Err(e) => {
                if let ConnError::Refused(_, Some(RefusalCode::TokenUnknown)) = e {
                    self.fleet().failures.fail(&address, now);
                }
                add(&self.metrics.joins_refused);
                return Err(e);
            }
        };

        let events = self.events();
        let auth = self.auth();
        let mut fleet = self.fleet();
        let account = auth.file.by_id(&user);
        let Some(binding) = account
            .and_then(|u| u.binding_live(now))
            .filter(|b| b.key == key)
        else {
            return Err(refuse_with(
                RefusalCode::Unbound,
                "this Hardpoint is not bound to a CIC account",
            ));
        };
        let bound_until = binding.expires_ms;
        let handle = account.map(|u| u.handle.clone()).unwrap_or_default();
        let mut left = BTreeSet::new();
        for old in fleet.conns_of(|l| l.user == user || l.key == key) {
            left.extend(fleet.close(old, "connected from another place", None));
        }
        let (outbox, rx) = mpsc::channel(OUTBOX);
        let (kill, killed) = watch::channel(None);
        let mut live = Live {
            user: user.clone(),
            key,
            bound_until,
            event: None,
            offered: Vec::new(),
            subscription: None,
            asked: None,
            asked_ms: 0,
            ask_due: true,
            pushed: Vec::new(),
            outbox,
            kill,
        };
        match pick {
            Pick::Attach(event) => {
                let ev = events.get(&event);
                let structure = ev.map(events::Event::structure);
                let unit = structure
                    .as_ref()
                    .and_then(|s| s.seat_of(&user))
                    .map(|(u, _)| u.id.clone());
                let grants = structure
                    .as_ref()
                    .map(|s| s.grants_of(&user).into_iter().collect())
                    .unwrap_or_default();
                let _ = live.outbox.try_send(
                    Message::Joined {
                        event: event.clone(),
                        name: ev.map(|e| e.name.clone()).unwrap_or_default(),
                        member: Some(user.clone()),
                        handle,
                        unit,
                        grants,
                        card_every_ms: None,
                    }
                    .encode(),
                );
                left.insert(event.clone());
                live.event = Some(event);
                add(&self.metrics.joins_ok);
            }
            Pick::Offer(offered) => {
                let _ = live.outbox.try_send(
                    Message::Events {
                        events: offered.clone(),
                    }
                    .encode(),
                );
                live.offered = offered;
            }
        }
        fleet.live.insert(conn, live);
        fleet.sync(&events, &auth.file, Some(&left), now);
        tracing::info!("a member connected, key {}", key.fingerprint());
        Ok((rx, killed))
    }

    /// `choose` from the list `events` offered.
    fn choose(&self, conn: u64, event: &str) -> Result<(), ConnError> {
        let events = self.events();
        let auth = self.auth();
        let mut fleet = self.fleet();
        let now = self.now_ms();
        let live = fleet
            .live
            .get_mut(&conn)
            .ok_or_else(|| refuse("not connected"))?;
        if live.event.is_some() {
            return Err(refuse("already in an event"));
        }
        let offered = live.offered.iter().any(|c| c.id == event);
        let Some(ev) = events
            .get(event)
            .filter(|e| offered && attachable(e, &live.user))
        else {
            return Err(refuse_with(
                RefusalCode::NoSuchEvent,
                "that event is not one you can join now",
            ));
        };
        let structure = ev.structure();
        let user = auth.file.by_id(&live.user);
        let line = Message::Joined {
            event: event.to_owned(),
            name: ev.name.clone(),
            member: Some(live.user.clone()),
            handle: user.map(|u| u.handle.clone()).unwrap_or_default(),
            unit: structure.seat_of(&live.user).map(|(u, _)| u.id.clone()),
            grants: structure.grants_of(&live.user).into_iter().collect(),
            card_every_ms: None,
        }
        .encode();
        live.event = Some(event.to_owned());
        live.offered.clear();
        fleet.push(conn, line);
        add(&self.metrics.joins_ok);
        fleet.sync(
            &events,
            &auth.file,
            Some(&BTreeSet::from([event.to_owned()])),
            now,
        );
        Ok(())
    }

    /// Relays a card from `conn` to its audience in the event, and updates its ship's card.
    fn relay_card(&self, conn: u64, mut card: Card) {
        let now = self.now_ms();
        let mut fleet = self.fleet();
        let Some(live) = fleet.live.get(&conn) else {
            return;
        };
        let (user, event) = (live.user.clone(), live.event.clone());
        let ok = card.member == live.key.to_string()
            && card.ship_unit().is_none()
            && card.check().is_ok();
        let Some((event, view)) = event
            .and_then(|e| fleet.views.get(&e).map(|v| (e, v)))
            .filter(|_| ok)
        else {
            add(&self.metrics.cards_refused);
            return;
        };
        // Viewers know a member by user id and account handle, never by key.
        card.member.clone_from(&user);
        if let Some(handle) = view.handles.get(&user) {
            card.handle.clone_from(handle);
        }
        let audience = view.structure.card_audience(&user);
        let ship = view
            .structure
            .seat_of(&user)
            .filter(|(u, _)| u.kind == UnitKind::Ship)
            .map(|(u, _)| u.id.clone());
        let mut dropped = fleet.deliver(&event, &audience, Some(&user), &card, now);
        fleet
            .reports
            .insert((event.clone(), user.clone()), Report { card, at: now });
        if let Some(ship) = ship {
            dropped += fleet.ship_update(&event, &ship, now, Some(&user));
        }
        add(&self.metrics.cards_relayed);
        self.metrics
            .cards_dropped
            .fetch_add(dropped as u64, Ordering::Relaxed);
    }

    /// A structure change from a member's app, applied as the portal would.
    fn member_change(&self, conn: u64, change: &StructureChange) -> Result<(), String> {
        let (user, event) = {
            let fleet = self.fleet();
            let live = fleet.live.get(&conn).ok_or("not connected")?;
            (
                live.user.clone(),
                live.event.clone().ok_or("choose an event first")?,
            )
        };
        let users = self.auth().file.clone();
        self.update_events(|file| {
            let ev = file.get_mut(&event).ok_or("No such event.")?;
            fleet::member_change(ev, &user, change, &users)
        })
        .map(|_| ())
    }

    async fn session<R, W>(
        self: &Arc<Self>,
        conn: u64,
        peer: IpAddr,
        binding: Binding,
        reader: &mut R,
        writer: &mut W,
        welcomed: &mut bool,
    ) -> Result<(), ConnError>
    where
        R: AsyncBufRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let mut buf = Vec::new();
        let key = self.handshake(reader, writer, &mut buf, &binding).await?;
        *welcomed = true;
        add(&self.metrics.handshakes_ok);

        let (token, event) = match timeout(CONNECT_TIMEOUT, read_line(reader, &mut buf)).await {
            Ok(Ok(Some((Message::Connect { token, event }, _)))) => (token, event),
            Ok(Ok(None) | Ok(Some((Message::Bye { .. }, _)))) => return Ok(()),
            Ok(Ok(Some((Message::Join { .. }, _)))) => return Err(refuse(JOIN_NOT_HOSTED)),
            Ok(Ok(Some(_))) => return Err(refuse("expected connect")),
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(refuse("no connect in time")),
        };
        let (mut outbox, mut killed) =
            self.connect(conn, key, peer, token.as_deref(), event.as_deref())?;

        let now = self.now_ms();
        let mut cards = Bucket::new(CARD_BURST, CARDS_PER_SEC, now);
        let mut messages = Bucket::new(MESSAGE_BURST, MESSAGES_PER_SEC, now);
        loop {
            tokio::select! {
                biased;
                _ = killed.changed() => {
                    let kill = killed.borrow().clone();
                    // Anything already queued goes first, so a removal is seen in order.
                    while let Ok(line) = outbox.try_recv() {
                        write_line(writer, &line).await?;
                    }
                    let kill = kill.unwrap_or(Kill { reason: String::new(), code: None });
                    return Err(ConnError::Refused(kill.reason, kill.code));
                }
                line = outbox.recv() => match line {
                    Some(line) => write_line(writer, &line).await?,
                    None => return Ok(()),
                },
                line = read_line(reader, &mut buf) => {
                    let Some((line, len)) = line? else { return Ok(()) };
                    let now = self.now_ms();
                    match line {
                        Message::Card { card } => {
                            if len > MAX_CARD_BYTES {
                                add(&self.metrics.cards_refused);
                            } else if cards.take(now) {
                                self.relay_card(conn, card);
                            } else {
                                add(&self.metrics.cards_dropped);
                            }
                            continue;
                        }
                        _ if !messages.take(now) => return Err(refuse("sending too fast")),
                        Message::Bye { .. } => return Ok(()),
                        Message::Subscribe { subscription } => {
                            self.fleet().subscribe(conn, subscription, now);
                        }
                        Message::Choose { event } => self.choose(conn, &event)?,
                        Message::Change { change } => {
                            if let Err(reason) = self.member_change(conn, &change) {
                                let line = Message::ChangeRefused { reason }.encode();
                                write_line(writer, &line).await?;
                            }
                        }
                        _ => return Err(refuse("unexpected message")),
                    }
                }
            }
        }
    }
}

/// Stops a spawned task when the owner goes.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_that_falls_behind_gets_a_fresh_snapshot_instead_of_its_backlog() {
        let (kill, _killed) = watch::channel(None);
        let mut w = Watcher {
            user: "u".to_owned(),
            event: "e".to_owned(),
            session: String::new(),
            address: String::new(),
            subscription: None,
            subscribes: Bucket::new(1, 1, 0),
            queue: Vec::new(),
            pending: BTreeMap::new(),
            snapshot_due: false,
            structure: String::new(),
            roster: String::new(),
            rollups: String::new(),
            rollups_ms: 0,
            kill,
        };
        let line = || LiveLine {
            event: "roster",
            data: "{}".to_owned(),
        };
        for _ in 0..STREAM_OUTBOX {
            w.queue(line());
        }
        assert_eq!(w.queue.len(), STREAM_OUTBOX);
        assert!(!w.snapshot_due);
        w.queue(line());
        assert!(w.queue.is_empty() && w.snapshot_due);
        w.queue(line());
        assert!(w.queue.is_empty(), "nothing queues while a snapshot is due");
    }
}
