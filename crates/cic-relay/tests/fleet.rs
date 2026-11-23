//! The fleet port on the account model, over real TLS: connection tokens (spent, expired,
//! unknown, revoked, kicked), reattaching by a bound key, choosing the event (listed or not),
//! unbinding, the role visibility matrix and the Unassigned bucket on the wire, rosters, ship
//! cards and their audience, consent and caps, changes from members' apps, and cross-event
//! isolation.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use cic_relay::events::{EventState, Seat, UnitKind};
use cic_relay::relay::{CARD_BURST, JOIN_NOT_HOSTED, MAX_CARD_BYTES};
use cic_relay::users::CONNECT_MS;
use common::*;
use fleet_proto::card::{FieldValue, Tone, card_fields, detail_fields, ship_card_unit};
use fleet_proto::ship::SourceKind;
use fleet_proto::structure::StructureChange;
use fleet_proto::{Card, Identity, Message, RefusalCode, Role, Subscription};

fn ident() -> Identity {
    Identity::generate().unwrap()
}

/// Members' cards (not ship cards) that arrived, by member id.
fn cards_from(messages: &[Message]) -> Vec<&Card> {
    messages
        .iter()
        .filter_map(|m| match m {
            Message::Card { card } if card.ship_unit().is_none() => Some(card),
            _ => None,
        })
        .collect()
}

fn ship_cards(messages: &[Message]) -> Vec<&Card> {
    messages
        .iter()
        .filter_map(|m| match m {
            Message::Card { card } if card.ship_unit().is_some() => Some(card),
            _ => None,
        })
        .collect()
}

/// The code of the refusal that answers `connect`.
async fn refused_at_connect(
    server: &Server,
    key: &Identity,
    token: Option<&str>,
    event: Option<&str>,
) -> Option<RefusalCode> {
    match connect_as(server, key, token, event).await {
        (_, Message::Refused { code, .. }) => code,
        (_, other) => panic!("not refused: {other:?}"),
    }
}

fn last_roster(messages: &[Message]) -> Option<&Message> {
    messages
        .iter()
        .rev()
        .find(|m| matches!(m, Message::Roster { .. }))
}

#[tokio::test]
async fn a_token_binds_the_key_and_cards_pass_within_a_ship() {
    let server = start().await;
    let event = server.open_event("Op One");
    let (vega, rho) = (server.user("vega"), server.user("rho"));
    server.add(&event, &[&vega, &rho]);
    let fleet = server.unit(&event, UnitKind::Fleet, "First", None);
    let ship = server.unit(&event, UnitKind::Ship, "Carrack", Some(&fleet));
    server.seat(&event, &vega, &ship, Seat::Pilot);
    server.seat(&event, &rho, &ship, Seat::Crew);
    let (a, b) = (ident(), ident());

    let token = server.token(&vega);
    let (mut ca, joined) = connect_as(&server, &a, Some(&token), None).await;
    let Message::Joined {
        event: e,
        name,
        member: id,
        handle,
        unit,
        ..
    } = joined
    else {
        panic!("{joined:?}");
    };
    assert_eq!((e.as_str(), name.as_str()), (event.as_str(), "Op One"));
    assert_eq!(id.as_deref(), Some(vega.as_str()), "the user id");
    assert_eq!(handle, "vega", "the account handle");
    assert_eq!(unit.as_deref(), Some(ship.as_str()));
    let pushed = ca.drain().await;
    assert!(
        pushed
            .iter()
            .any(|m| matches!(m, Message::Structure { .. }))
    );
    assert!(last_roster(&pushed).is_some());

    // The binding: this key, until 12 hours after the token was issued, and the token spent.
    {
        let auth = server.relay.auth();
        let u = auth.file.by_id(&vega).unwrap();
        let b = u.hardpoint.binding.as_ref().unwrap();
        let c = u.hardpoint.connect.as_ref().unwrap();
        assert_eq!(b.key, a.public());
        assert_eq!(b.expires_ms, c.issued_ms + CONNECT_MS);
        assert!(c.spent_ms.is_some());
    }

    let mut cb = member(&server, &b, &rho).await;
    ca.drain().await;
    let mut card = card_of(&a, "90%");
    card.handle = "Not My Name".to_owned();
    ca.send(&Message::Card { card }).await;
    let got = cb.next_card().await.expect("crew see their pilot");
    assert_eq!(got.member, vega, "cards carry the user id, not the key");
    assert_eq!(got.handle, "vega", "and the account handle");

    // A card claiming another key, or a ship card from a member, is refused.
    ca.send(&Message::Card {
        card: card_of(&b, "1%"),
    })
    .await;
    let mut ship_claim = card_of(&a, "1%");
    ship_claim.member = format!("ship:{ship}");
    ca.send(&Message::Card { card: ship_claim }).await;
    assert!(cb.next_card().await.is_none());
    let m = server.relay.metrics.render();
    assert!(m.contains("cic_joins_ok_total 2"), "{m}");
    assert!(m.contains("cic_cards_refused_total 2"), "{m}");
}

#[tokio::test]
async fn tokens_are_refused_when_unknown_spent_expired_or_revoked() {
    let server = start().await;
    let event = server.open_event("Op");
    let vega = server.user("vega");
    server.add(&event, &[&vega]);

    assert_eq!(
        refused_at_connect(&server, &ident(), Some(&"A".repeat(43)), None).await,
        Some(RefusalCode::TokenUnknown)
    );

    let token = server.token(&vega);
    let (_first, joined) = connect_as(&server, &ident(), Some(&token), None).await;
    assert!(matches!(joined, Message::Joined { .. }));
    let (mut again, answer) = connect_as(&server, &ident(), Some(&token), None).await;
    let Message::Refused { code, .. } = answer else {
        panic!("{answer:?}");
    };
    assert_eq!(code, Some(RefusalCode::TokenSpent));
    assert_eq!(again.recv().await, None);

    // Expired: issued more than 12 hours ago.
    let old = server.token(&vega);
    server
        .relay
        .update_users(|auth| {
            let c = auth
                .file
                .by_id_mut(&vega)
                .unwrap()
                .hardpoint
                .connect
                .as_mut()
                .unwrap();
            c.issued_ms -= CONNECT_MS + 1;
            c.expires_ms -= CONNECT_MS + 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        refused_at_connect(&server, &ident(), Some(&old), None).await,
        Some(RefusalCode::TokenExpired)
    );

    let one = server.token(&vega);

    // Revoked.
    server
        .relay
        .update_users(|auth| {
            auth.file.by_id_mut(&vega).unwrap().revoked = true;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        refused_at_connect(&server, &ident(), Some(&one), None).await,
        Some(RefusalCode::Revoked)
    );
}

#[tokio::test]
async fn a_bound_key_reattaches_without_a_token_until_its_binding_ends() {
    let server = start().await;
    let event = server.open_event("Op");
    let vega = server.user("vega");
    server.add(&event, &[&vega]);
    let key = ident();

    assert_eq!(
        refused_at_connect(&server, &key, None, None).await,
        Some(RefusalCode::Unbound)
    );

    let first = member(&server, &key, &vega).await;
    drop(first);
    tokio::time::sleep(QUIET).await;
    let (_again, answer) = connect_as(&server, &key, None, Some(&event)).await;
    assert!(
        matches!(answer, Message::Joined { event: ref e, .. } if *e == event),
        "{answer:?}"
    );

    // Another key, or the same key after the 12 hours, is refused.
    assert_eq!(
        refused_at_connect(&server, &ident(), None, None).await,
        Some(RefusalCode::Unbound)
    );
    server
        .relay
        .update_users(|auth| {
            let b = auth
                .file
                .by_id_mut(&vega)
                .unwrap()
                .hardpoint
                .binding
                .as_mut()
                .unwrap();
            b.expires_ms = 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        refused_at_connect(&server, &key, None, None).await,
        Some(RefusalCode::TokenExpired)
    );
}

#[tokio::test]
async fn the_member_chooses_among_open_events_or_names_one() {
    let server = start().await;
    let (one, two) = (server.open_event("Op One"), server.open_event("Op Two"));
    let vega = server.user("vega");
    server.add(&one, &[&vega]);
    server.add(&two, &[&vega]);

    let token = server.token(&vega);
    let (mut c, answer) = connect_as(&server, &ident(), Some(&token), None).await;
    let Message::Events { events } = answer else {
        panic!("{answer:?}");
    };
    let ids: BTreeSet<&str> = events.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, BTreeSet::from([one.as_str(), two.as_str()]));
    // The list changes: sent again.
    let three = server.open_event("Op Three");
    server.add(&three, &[&vega]);
    match c.recv().await {
        Some(Message::Events { events }) => assert_eq!(events.len(), 3),
        other => panic!("{other:?}"),
    }
    c.send(&Message::Choose { event: two.clone() }).await;
    match c.recv().await {
        Some(Message::Joined { event, .. }) => assert_eq!(event, two),
        other => panic!("{other:?}"),
    }

    // Choosing an event not offered is refused.
    let token = server.token(&vega);
    let (mut c, _) = connect_as(&server, &ident(), Some(&token), None).await;
    c.send(&Message::Choose {
        event: "e-nope".to_owned(),
    })
    .await;
    assert_eq!(refusal(&mut c).await.1, Some(RefusalCode::NoSuchEvent));

    // Naming an event joins it at once.
    let token = server.token(&vega);
    let (_c, answer) = connect_as(&server, &ident(), Some(&token), Some(&one)).await;
    assert!(matches!(answer, Message::Joined { ref event, .. } if *event == one));
    // One the user may not attach to is ignored: the list is offered.
    let gone = server.open_event("Op Gone");
    let token = server.token(&vega);
    let (_c, answer) = connect_as(&server, &ident(), Some(&token), Some(&gone)).await;
    assert!(matches!(answer, Message::Events { ref events } if events.len() == 3));
}

#[tokio::test]
async fn an_unlisted_event_is_offered_like_a_listed_one() {
    let server = start().await;
    let (listed, hidden) = (server.open_event("Op Open"), server.open_event("Op Quiet"));
    server.edit(&hidden, |ev| {
        ev.listed = false;
        Ok(())
    });
    let vega = server.user("vega");
    server.add(&listed, &[&vega]);
    server.add(&hidden, &[&vega]);
    // Signed up for neither: not offered.
    let rho = server.user("rho");

    let token = server.token(&vega);
    let (mut c, answer) = connect_as(&server, &ident(), Some(&token), None).await;
    let Message::Events { events } = answer else {
        panic!("{answer:?}");
    };
    let ids: BTreeSet<&str> = events.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, BTreeSet::from([listed.as_str(), hidden.as_str()]));
    let quiet = events.iter().find(|e| e.id == hidden).unwrap();
    assert_eq!(quiet.name, "Op Quiet");
    c.send(&Message::Choose {
        event: hidden.clone(),
    })
    .await;
    match c.recv().await {
        Some(Message::Joined { event, .. }) => assert_eq!(event, hidden),
        other => panic!("{other:?}"),
    }

    // Alone, it is joined at once, as a listed one would be.
    server.edit(&listed, |ev| ev.set_state(ADMIN, EventState::Closed));
    let token = server.token(&vega);
    let (_c, answer) = connect_as(&server, &ident(), Some(&token), None).await;
    assert!(
        matches!(answer, Message::Joined { ref event, .. } if *event == hidden),
        "{answer:?}"
    );

    let token = server.token(&rho);
    let (_c, answer) = connect_as(&server, &ident(), Some(&token), Some(&hidden)).await;
    assert!(
        matches!(answer, Message::Events { ref events } if events.is_empty()),
        "{answer:?}"
    );
}

#[tokio::test]
async fn unbind_new_codes_revoke_and_kick_drop_the_live_connection() {
    let server = start().await;
    let event = server.open_event("Op");
    let (vega, rho, kite) = (server.user("vega"), server.user("rho"), server.user("kite"));
    server.add(&event, &[&vega, &rho, &kite]);

    let mut c = member(&server, &ident(), &vega).await;
    server.relay.unbind(&vega);
    // The account still holds its binding here, so only the connection went.
    assert_eq!(refusal(&mut c).await.1, Some(RefusalCode::Unbound));

    // A new connection code drops the binding and the connection at once.
    let mut c = member(&server, &ident(), &vega).await;
    let _ = server.token(&vega);
    assert_eq!(refusal(&mut c).await.1, Some(RefusalCode::Unbound));

    let mut c = member(&server, &ident(), &rho).await;
    server
        .relay
        .update_users(|auth| {
            auth.file.by_id_mut(&rho).unwrap().revoked = true;
            Ok(())
        })
        .unwrap();
    assert_eq!(refusal(&mut c).await.1, Some(RefusalCode::Revoked));

    let key = ident();
    let mut c = member(&server, &key, &kite).await;
    let now = server.relay.now_ms();
    server.edit(&event, |ev| ev.remove(ADMIN, &kite, true, now));
    assert_eq!(refusal(&mut c).await.1, Some(RefusalCode::Kicked));
    // Still bound here, but kicked from the only event: refused at connect.
    assert_eq!(
        refused_at_connect(&server, &key, None, None).await,
        Some(RefusalCode::Kicked)
    );
}

#[tokio::test]
async fn one_connection_per_account() {
    let server = start().await;
    let event = server.open_event("Op");
    let vega = server.user("vega");
    server.add(&event, &[&vega]);
    let key = ident();
    let mut old = member(&server, &key, &vega).await;
    let (_new, answer) = connect_as(&server, &key, None, None).await;
    assert!(matches!(answer, Message::Joined { .. }));
    assert_eq!(refused(&mut old).await, "connected from another place");
    assert_eq!(server.relay.fleet().connected_in(&event), 1);
}

#[tokio::test]
async fn join_is_peer_to_peer_and_refused_here() {
    let server = start().await;
    let mut c = handshake(&server, &ident()).await;
    c.send(&Message::Join {
        code: Some("ABCD-EFGH-JKLM".to_owned()),
        handle: "Vega".to_owned(),
    })
    .await;
    assert_eq!(refused(&mut c).await, JOIN_NOT_HOSTED);
}

/// The plan's structure: an admiral; a fleet with two ships (one with a captain); a wing with
/// a squadron of two fighters; a ground force with a squad; and one Unassigned member.
struct Op {
    event: String,
    ids: BTreeMap<&'static str, String>,
    ship1: String,
    ship2: String,
    squadron: String,
}

const NAMES: [&str; 14] = [
    "adm", "fc", "cap", "pil", "crew", "pil2", "wc", "sc", "p1", "gc", "sqc", "sol", "loose",
    "other",
];

fn op(server: &Server) -> Op {
    let event = server.open_event("Op");
    let ids: BTreeMap<&'static str, String> = NAMES.iter().map(|n| (*n, server.user(n))).collect();
    let id = |n: &str| ids[n].clone();
    let all: Vec<String> = NAMES
        .iter()
        .filter(|n| **n != "other")
        .map(|n| id(n))
        .collect();
    let refs: Vec<&str> = all.iter().map(String::as_str).collect();
    server.add(&event, &refs);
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
    Op {
        event,
        ids,
        ship1,
        ship2,
        squadron,
    }
}

/// Everyone in the op connected, with what arrived first.
async fn connect_all(server: &Server, o: &Op) -> BTreeMap<&'static str, (Identity, Conn)> {
    let mut conns = BTreeMap::new();
    for n in NAMES.iter().filter(|n| **n != "other") {
        let key = ident();
        let conn = member(server, &key, &o.ids[n]).await;
        conns.insert(*n, (key, conn));
    }
    for (_, c) in conns.values_mut() {
        c.drain().await;
    }
    conns
}

/// Sends a card from `from` and returns who received it, and who received a ship card.
async fn receivers(
    conns: &mut BTreeMap<&'static str, (Identity, Conn)>,
    from: &str,
    o: &Op,
) -> (BTreeSet<&'static str>, BTreeMap<&'static str, Vec<Card>>) {
    let card = card_of(&conns[from].0, "77%");
    conns
        .get_mut(from)
        .unwrap()
        .1
        .send(&Message::Card { card })
        .await;
    tokio::time::sleep(QUIET).await;
    let mut got = BTreeSet::new();
    let mut ships = BTreeMap::new();
    for (name, (_, conn)) in conns.iter_mut() {
        let seen = conn.waiting(Duration::from_millis(30)).await;
        if cards_from(&seen).iter().any(|c| c.member == o.ids[from]) {
            got.insert(*name);
        }
        let s: Vec<Card> = ship_cards(&seen).into_iter().cloned().collect();
        if !s.is_empty() {
            ships.insert(*name, s);
        }
    }
    (got, ships)
}

#[tokio::test]
async fn the_role_visibility_matrix_on_the_wire() {
    let server = start().await;
    let o = op(&server);
    let mut conns = connect_all(&server, &o).await;
    let expect: [(&str, &[&str]); 9] = [
        ("pil", &["adm", "cap", "crew", "fc"]),
        ("pil2", &["adm", "fc"]),
        ("cap", &["adm", "crew", "fc", "pil"]),
        ("fc", &["adm"]),
        ("p1", &["adm", "sc", "wc"]),
        ("sc", &["adm", "p1", "wc"]),
        ("sol", &["adm", "gc", "sqc"]),
        ("sqc", &["adm", "gc", "sol"]),
        // Unassigned: nobody, the admiral and commanders included.
        ("loose", &[]),
    ];
    for (from, want) in expect {
        let (got, _) = receivers(&mut conns, from, &o).await;
        let want: BTreeSet<&str> = want.iter().copied().collect();
        assert_eq!(got, want, "who receives {from}'s card");
    }
}

#[tokio::test]
async fn unassigned_members_are_roster_entries_for_commanders_only() {
    let server = start().await;
    let o = op(&server);
    let loose = o.ids["loose"].clone();
    let mut conns = BTreeMap::new();
    let mut seen_by: BTreeMap<&str, Vec<Message>> = BTreeMap::new();
    for n in NAMES.iter().filter(|n| **n != "other") {
        let key = ident();
        let token = server.token(&o.ids[n]);
        let (mut conn, joined) = connect_as(&server, &key, Some(&token), None).await;
        assert!(matches!(joined, Message::Joined { .. }), "{joined:?}");
        seen_by.insert(n, conn.drain().await);
        conns.insert(*n, (key, conn));
    }
    for (name, (_, conn)) in conns.iter_mut() {
        let seen = seen_by.get_mut(name).unwrap();
        seen.extend(conn.drain().await);
        let seen = &*seen;
        let Some(Message::Roster { members, .. }) = last_roster(seen) else {
            panic!("{name}: no roster");
        };
        let entry = members.iter().find(|m| m.member == loose);
        let commander = ["adm", "fc", "wc", "sc", "gc", "sqc"].contains(name);
        if *name == "loose" {
            let me = entry.expect("their own entry");
            assert_eq!((me.role, me.unit.as_ref()), (None, None));
        } else if commander {
            let e = entry.unwrap_or_else(|| panic!("{name} sees the Unassigned"));
            assert_eq!(e.handle.as_deref(), Some("loose"));
            assert!(e.connected(), "connected, so the key is there");
        } else {
            assert!(entry.is_none(), "{name} does not see the Unassigned");
        }
        let structure = seen.iter().rev().find_map(|m| match m {
            Message::Structure { structure } => Some(structure),
            _ => None,
        });
        if let Some(s) = structure {
            assert_eq!(
                s.unassigned.contains(&loose),
                commander,
                "{name}: the bucket in the structure"
            );
        }
    }
    // The member's own view: only their own card's audience, which is themselves.
    let (got, ships) = receivers(&mut conns, "loose", &o).await;
    assert!(got.is_empty() && ships.is_empty());
}

#[tokio::test]
async fn rosters_carry_user_ids_and_a_key_only_while_connected() {
    let server = start().await;
    let o = op(&server);
    let key = ident();
    let mut cap = member(&server, &key, &o.ids["cap"]).await;
    let mut pil = member(&server, &ident(), &o.ids["pil"]).await;
    let seen = cap.drain().await;
    let Some(Message::Roster { you, members }) = last_roster(&seen) else {
        panic!("no roster");
    };
    assert!(you.iter().any(|g| g.role == Role::Captain));
    let by_id = |n: &str| members.iter().find(|m| m.member == o.ids[n]).unwrap();
    assert_eq!(by_id("cap").key, Some(key.public()));
    assert_eq!(by_id("cap").unit.as_deref(), Some(o.ship1.as_str()));
    assert_eq!(by_id("pil").role, Some(Role::Pilot));
    assert!(by_id("pil").connected());
    assert!(!by_id("crew").connected(), "not connected yet");
    assert_eq!(by_id("crew").handle.as_deref(), Some("crew"));
    assert!(by_id("adm").role == Some(Role::Admiral) && !by_id("adm").connected());
    assert!(
        by_id("fc").role == Some(Role::FleetCommander),
        "the lead above"
    );
    assert!(
        !members.iter().any(|m| m.member == o.ids["pil2"]),
        "captains see their own ship only"
    );
    pil.drain().await;
    drop(pil);
    let seen = cap.drain().await;
    let Some(Message::Roster { members, .. }) = last_roster(&seen) else {
        panic!("no roster after a disconnect");
    };
    let p = members.iter().find(|m| m.member == o.ids["pil"]).unwrap();
    assert!(!p.connected());
}

#[tokio::test]
async fn ship_cards_come_from_the_pilot_and_never_widen_its_audience() {
    let server = start().await;
    let o = op(&server);

    // The isolation rule on the structure itself: for every ship and every seated source.
    let s = server.relay.events().get(&o.event).unwrap().structure();
    for ship in s
        .units
        .iter()
        .filter(|u| u.kind == fleet_proto::structure::UnitKind::Ship)
    {
        for seat in &ship.seats {
            assert!(
                s.ship_card_audience(&ship.id, &seat.member)
                    .is_subset(&s.card_audience(&seat.member)),
                "ship {} from {}",
                ship.id,
                seat.member
            );
        }
    }

    let fighter = server
        .relay
        .events()
        .get(&o.event)
        .unwrap()
        .member(&o.ids["p1"])
        .and_then(|m| m.unit.clone())
        .unwrap();
    let mut conns = connect_all(&server, &o).await;
    for (from, ship) in [("pil", &o.ship1), ("pil2", &o.ship2), ("p1", &fighter)] {
        let (got, ships) = receivers(&mut conns, from, &o).await;
        let mut audience = got.clone();
        audience.insert(from);
        let reached: BTreeSet<&str> = ships.keys().copied().collect();
        assert!(!reached.is_empty(), "{from}: a ship card");
        assert!(
            reached.is_subset(&audience),
            "{from}: ship card to {reached:?}, card to {audience:?}"
        );
        for cards in ships.values() {
            let card = cards.last().unwrap();
            assert_eq!(ship_card_unit(&card.member), Some(ship.as_str()));
            let source = card.source.as_ref().unwrap();
            assert_eq!(source.kind, SourceKind::Pilot);
            assert_eq!(source.member.as_deref(), Some(o.ids[from].as_str()));
            assert_eq!(source.label(), format!("via {from} (Pilot)"));
            assert!(
                card.fields.ids().all(|f| f.starts_with("ship.")),
                "only the source's ship fields"
            );
            assert!(card.check().is_ok());
        }
    }
    let (_, ships) = receivers(&mut conns, "pil", &o).await;
    assert!(ships.contains_key("cap") && ships.contains_key("crew"));
    assert!(!ships.contains_key("pil2"), "not another ship's crew");
    // A fighter: its squadron sees it.
    let (_, ships) = receivers(&mut conns, "p1", &o).await;
    let reached: BTreeSet<&str> = ships.keys().copied().collect();
    assert!(reached.contains("sc") && reached.contains("wc"));
    let squadron = s.unit(&fighter).and_then(|u| u.parent.clone());
    assert_eq!(squadron.as_deref(), Some(o.squadron.as_str()));
}

#[tokio::test]
async fn structure_changes_reach_connections_at_once() {
    let server = start().await;
    let o = op(&server);
    let key = ident();
    let mut loose = member(&server, &key, &o.ids["loose"]).await;
    let mut cap = member(&server, &ident(), &o.ids["cap"]).await;
    // Placed out of Unassigned: their structure shows the unit at once, and the captain sees
    // their card.
    server.seat(&o.event, &o.ids["loose"], &o.ship1, Seat::Crew);
    let seen = loose.drain().await;
    let placed = seen.iter().any(|m| match m {
        Message::Structure { structure } => structure.seat_of(&o.ids["loose"]).is_some(),
        _ => false,
    });
    assert!(placed, "{seen:?}");
    cap.drain().await;
    loose
        .send(&Message::Card {
            card: card_of(&key, "1%"),
        })
        .await;
    let got = cap.next_card().await.expect("now in the captain's crew");
    assert_eq!(got.member, o.ids["loose"]);

    // Removed: closed with a reason.
    let now = server.relay.now_ms();
    server.edit(&o.event, |ev| ev.remove(ADMIN, &o.ids["loose"], false, now));
    assert_eq!(refused(&mut loose).await, "you were removed from the event");
    // The event closed: everyone attached is closed.
    server.edit(&o.event, |ev| {
        ev.set_state(ADMIN, cic_relay::events::EventState::Closed)
    });
    assert_eq!(refused(&mut cap).await, "the event was closed");
}

#[tokio::test]
async fn commanders_place_members_from_their_app_within_their_units() {
    let server = start().await;
    let o = op(&server);
    let mut sqc = member(&server, &ident(), &o.ids["sqc"]).await;
    let mut cap = member(&server, &ident(), &o.ids["cap"]).await;
    let squad = server
        .relay
        .events()
        .get(&o.event)
        .unwrap()
        .member(&o.ids["sol"])
        .unwrap()
        .unit
        .clone()
        .unwrap();
    sqc.send(&Message::Change {
        change: StructureChange::Place {
            member: o.ids["loose"].clone(),
            unit: Some(squad.clone()),
            role: None,
        },
    })
    .await;
    tokio::time::sleep(QUIET).await;
    let placed = server
        .relay
        .events()
        .get(&o.event)
        .unwrap()
        .member(&o.ids["loose"])
        .unwrap()
        .clone();
    assert_eq!(placed.unit.as_deref(), Some(squad.as_str()));
    assert_eq!(placed.seat, Some(Seat::Soldier));

    // A captain commands nobody else's seat; unit edits are portal work.
    cap.drain().await;
    for change in [
        StructureChange::Place {
            member: o.ids["pil2"].clone(),
            unit: Some(o.ship1.clone()),
            role: Some(Role::Crew),
        },
        StructureChange::RenameUnit {
            id: o.ship1.clone(),
            name: "Mine".to_owned(),
        },
    ] {
        cap.send(&Message::Change { change }).await;
        match cap.recv().await {
            Some(Message::ChangeRefused { .. }) => {}
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn subscriptions_and_consent_shape_what_arrives() {
    let server = start().await;
    let o = op(&server);
    let (a, b) = (ident(), ident());
    let mut pil = member(&server, &a, &o.ids["pil"]).await;
    let mut crew = member(&server, &b, &o.ids["crew"]).await;
    pil.drain().await;
    crew.send(&Message::Subscribe {
        subscription: Subscription::of(["ship.hull"]),
    })
    .await;
    pil.send(&Message::Card {
        card: card_of(&a, "50%"),
    })
    .await;
    let got = crew.next_card().await.unwrap();
    assert_eq!(got.fields.ids().collect::<Vec<_>>(), ["ship.hull"]);

    // A card with a field outside what it says it shares is refused whole.
    let mut sneaky = card_of(&a, "50%");
    sneaky.sharing.character = false;
    sneaky.state = None;
    pil.send(&Message::Card { card: sneaky }).await;
    assert!(crew.next_card().await.is_none());
}

/// The next `subscribe` the relay sends, skipping other messages; `None` if none comes within
/// a few seconds (a change within the ask gap waits for the next tick).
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

fn with_detail() -> Subscription {
    let mut s = Subscription::of(card_fields().map(|f| f.id));
    s.fields.extend(detail_fields().map(|f| f.id));
    s
}

fn detail_card(identity: &Identity) -> Card {
    let mut card = card_of(identity, "80%");
    card.sharing.detail = true;
    card.fields
        .0
        .push(("detail.speed", FieldValue::text("120 m/s", Tone::Ok)));
    card
}

#[tokio::test]
async fn a_detail_view_asks_its_sender_for_the_detail_fields_while_open() {
    let server = start().await;
    let o = op(&server);
    let (kp, kc) = (ident(), ident());
    let mut pil = member(&server, &kp, &o.ids["pil"]).await;
    let mut crew = member(&server, &kc, &o.ids["crew"]).await;
    let mut cap = member(&server, &ident(), &o.ids["cap"]).await;
    let mut pil2 = member(&server, &ident(), &o.ids["pil2"]).await;
    for c in [&mut pil, &mut crew, &mut cap, &mut pil2] {
        c.drain().await;
    }
    assert!(
        !pil.waiting(QUIET)
            .await
            .iter()
            .any(|m| matches!(m, Message::Subscribe { .. })),
        "nobody asked for more than the card fields: no subscribe"
    );

    cap.send(&Message::Subscribe {
        subscription: Subscription::of(["ship.hull"]),
    })
    .await;
    tokio::time::sleep(QUIET).await;
    crew.send(&Message::Subscribe {
        subscription: with_detail(),
    })
    .await;
    let ask = next_ask(&mut pil).await.expect("the sender is asked");
    assert_eq!(ask, with_detail());

    pil.send(&Message::Card {
        card: detail_card(&kp),
    })
    .await;
    let got = crew.next_card().await.unwrap();
    assert!(got.fields.ids().any(|f| f == "detail.speed"), "{got:?}");
    let got = cap.next_card().await.unwrap();
    assert_eq!(got.fields.ids().collect::<Vec<_>>(), ["ship.hull"]);
    assert!(pil2.next_card().await.is_none(), "outside the audience");

    // Closed: back to the card fields.
    crew.send(&Message::Subscribe {
        subscription: Subscription::of(card_fields().map(|f| f.id)),
    })
    .await;
    let ask = next_ask(&mut pil).await.expect("asked again");
    assert!(!asks_detail(&ask), "{ask:?}");

    // Dropped while open.
    crew.send(&Message::Subscribe {
        subscription: with_detail(),
    })
    .await;
    assert!(asks_detail(&next_ask(&mut pil).await.unwrap()));
    drop(crew);
    let ask = next_ask(&mut pil).await.expect("asked on the drop");
    assert!(!asks_detail(&ask), "{ask:?}");

    // Moved out of the audience while open.
    let mut crew = member(&server, &kc, &o.ids["crew"]).await;
    crew.send(&Message::Subscribe {
        subscription: with_detail(),
    })
    .await;
    assert!(asks_detail(&next_ask(&mut pil).await.unwrap()));
    server.seat(&o.event, &o.ids["crew"], &o.ship2, Seat::Crew);
    let ask = next_ask(&mut pil).await.expect("asked on the move");
    assert!(!asks_detail(&ask), "{ask:?}");
    pil.send(&Message::Card {
        card: detail_card(&kp),
    })
    .await;
    assert!(
        crew.next_card().await.is_none(),
        "no longer in the audience"
    );
}

#[tokio::test]
async fn cards_are_capped_in_rate_and_size() {
    let server = start().await;
    let o = op(&server);
    let a = ident();
    let mut pil = member(&server, &a, &o.ids["pil"]).await;
    let mut crew = member(&server, &ident(), &o.ids["crew"]).await;
    pil.drain().await;

    let mut big = card_of(&a, "1");
    big.fields.0[0].1 = FieldValue::text("x".repeat(MAX_CARD_BYTES), Tone::Ok);
    pil.send(&Message::Card { card: big }).await;
    assert!(
        crew.next_card().await.is_none(),
        "an oversize card is dropped"
    );

    let sent = CARD_BURST as usize * 3;
    for n in 0..sent {
        pil.send(&Message::Card {
            card: card_of(&a, &n.to_string()),
        })
        .await;
    }
    let mut got = 0;
    while crew.next_card().await.is_some() {
        got += 1;
    }
    assert!(got >= CARD_BURST as usize && got < sent, "{got} of {sent}");
    assert!(
        server
            .relay
            .metrics
            .render()
            .contains("cic_cards_dropped_total")
    );
}

#[tokio::test]
async fn cross_event_isolation() {
    let server = start().await;
    let (one, two) = (server.open_event("One"), server.open_event("Two"));
    let (a, b, both) = (server.user("a"), server.user("b"), server.user("both"));
    server.add(&one, &[&a, &both]);
    server.add(&two, &[&b, &both]);
    for event in [&one, &two] {
        let fleet = server.unit(event, UnitKind::Fleet, "F", None);
        let ship = server.unit(event, UnitKind::Ship, "S", Some(&fleet));
        server.seat(event, &both, &ship, Seat::Pilot);
        let other = if event == &one { &a } else { &b };
        server.seat(event, other, &ship, Seat::Crew);
    }
    let (ka, kb, kboth) = (ident(), ident(), ident());
    let mut ca = member(&server, &ka, &a).await;
    let mut cb = member(&server, &kb, &b).await;
    // In both events: attached to the one chosen, and only there.
    let token = server.token(&both);
    let (mut cboth, answer) = connect_as(&server, &kboth, Some(&token), None).await;
    assert!(matches!(answer, Message::Events { ref events } if events.len() == 2));
    cboth.send(&Message::Choose { event: one.clone() }).await;
    cboth.drain().await;
    ca.drain().await;
    cb.drain().await;

    cboth
        .send(&Message::Card {
            card: card_of(&kboth, "50%"),
        })
        .await;
    assert!(ca.next_card().await.is_some(), "same event");
    assert!(cb.next_card().await.is_none(), "never across events");
    assert!(cb.next_ship_card().await.is_none());
    cb.send(&Message::Card {
        card: card_of(&kb, "10%"),
    })
    .await;
    assert!(cboth.next_card().await.is_none());
    assert!(ca.next_card().await.is_none());
    // A roster lists only this event's members.
    let roster_one = server
        .relay
        .events()
        .get(&one)
        .unwrap()
        .structure()
        .members();
    assert!(!roster_one.contains(&b));
}
