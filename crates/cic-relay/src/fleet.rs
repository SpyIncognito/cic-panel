//! What the fleet port sends, worked out from the account model: the events a user may attach
//! to, rosters, and cards as each viewer receives them. Who sees what is fleet-proto's
//! [`EventStructure`] rules, over [`Event::structure`]; user ids become keys only here, through
//! each account's live binding, and only for members who are connected.

use std::collections::BTreeSet;

use fleet_proto::card::card_fields;
use fleet_proto::message::{EventChoice, RosterEntry};
use fleet_proto::structure::{EventStructure, StructureChange, UnitKind};
use fleet_proto::{Card, Message, PublicKey, Role, Subscription};

use crate::events::{Actor, Event, EventState, EventsFile, Seat};
use crate::users::UsersFile;

/// Whether `user` may attach to `event` now: a member, not kicked, and the event open.
pub fn attachable(event: &Event, user: &str) -> bool {
    event.state == EventState::Open && !event.is_banned(user) && event.member(user).is_some()
}

/// The open events `user` may attach to, for `events`.
pub fn choices(events: &EventsFile, user: &str) -> Vec<EventChoice> {
    events
        .events
        .iter()
        .filter(|e| attachable(e, user))
        .map(|e| EventChoice {
            id: e.id.clone(),
            name: e.name.clone(),
            unit: e.member(user).and_then(|m| m.unit.clone()),
            role: e.top_role(user).map(|r| r.proto()),
        })
        .collect()
}

/// The ship or squad `member` sits in, else the first unit they lead.
pub fn home_unit(structure: &EventStructure, member: &str) -> Option<String> {
    structure
        .seat_of(member)
        .map(|(u, _)| u.id.clone())
        .or_else(|| {
            structure
                .units
                .iter()
                .find(|u| u.lead.iter().any(|m| m == member))
                .map(|u| u.id.clone())
        })
}

/// `viewer`'s roster. `connected` gives the key of a member attached to this event now.
pub fn roster(
    structure: &EventStructure,
    viewer: &str,
    users: &UsersFile,
    connected: impl Fn(&str) -> Option<PublicKey>,
) -> Message {
    let members = structure
        .roster_for(viewer)
        .into_iter()
        .map(|member| RosterEntry {
            handle: users.by_id(&member).map(|u| u.handle.clone()),
            role: structure.top_role(&member),
            unit: home_unit(structure, &member),
            key: connected(&member),
            member,
        })
        .collect();
    Message::Roster {
        you: structure.grants_of(viewer).into_iter().collect(),
        members,
    }
}

/// `card` with only the fields the viewer subscribed to.
pub fn card_for(card: &Card, subscription: Option<&Subscription>) -> Card {
    let mut card = card.clone();
    if let Some(sub) = subscription {
        card.fields.retain(|id| sub.wants(id));
    }
    card
}

/// What a sender is asked for: every field its viewers subscribed to. A viewer that has not
/// subscribed counts as every card field, what a sender sends until it is asked.
pub fn wanted<'a>(viewers: impl IntoIterator<Item = Option<&'a Subscription>>) -> Subscription {
    let every = every_card_field();
    viewers.into_iter().fold(Subscription::default(), |all, s| {
        all.union(s.unwrap_or(&every))
    })
}

/// What a sender sends before the server asks: every card field, the `detail.*` ones left out.
pub fn every_card_field() -> Subscription {
    Subscription::of(card_fields().map(|f| f.id))
}

/// Who a ship card goes to: those who see the ship, within its source's own card audience.
/// With no source (offline, not shared) the reference is the ship's Pilot, else whoever sits
/// in it first, so the audience is never wider than a seated member's.
pub fn ship_audience(structure: &EventStructure, unit: &str, card: &Card) -> BTreeSet<String> {
    let seats = structure
        .unit(unit)
        .map(|u| u.seats.as_slice())
        .unwrap_or(&[]);
    let reference = card
        .source
        .as_ref()
        .and_then(|s| s.member.clone())
        .or_else(|| {
            seats
                .iter()
                .find(|s| s.role == Role::Pilot)
                .or_else(|| seats.first())
                .map(|s| s.member.clone())
        });
    reference.map_or_else(BTreeSet::new, |r| structure.ship_card_audience(unit, &r))
}

fn seat_for(role: Role) -> Result<Seat, String> {
    match role {
        Role::Pilot => Ok(Seat::Pilot),
        Role::Copilot => Ok(Seat::Copilot),
        Role::Crew => Ok(Seat::Crew),
        Role::Soldier => Ok(Seat::Soldier),
        _ => Err(format!("{} is not a seat.", role.label())),
    }
}

/// fleet-proto's first free seat: Pilot, then Copilot, then Crew; Soldier in a squad; a
/// squadron takes a pilot, who gets their own ship.
fn first_free_seat(structure: &EventStructure, unit: &str) -> Result<Seat, String> {
    let u = structure.unit(unit).ok_or("No such unit.")?;
    match u.kind {
        UnitKind::Squadron => return Ok(Seat::Pilot),
        UnitKind::Squad => return Ok(Seat::Soldier),
        _ => {}
    }
    let taken = |r: Role| u.seats.iter().any(|s| s.role == r);
    structure
        .seat_roles(u)
        .iter()
        .find(|r| !matches!(r, Role::Pilot | Role::Copilot) || !taken(**r))
        .map(|r| seat_for(*r))
        .unwrap_or_else(|| Err("That unit has no free seat.".to_owned()))
}

/// A change from a member's app. Allowed by fleet-proto's [`EventStructure::may_change`], then
/// applied through the portal's own rules, so it must pass both. Only `place` and `setLead`
/// come over the wire; the rest is portal work.
pub fn member_change(
    event: &mut Event,
    actor: &str,
    change: &StructureChange,
    users: &UsersFile,
) -> Result<String, String> {
    let structure = event.structure();
    if !structure.may_change(actor, change) {
        return Err("That is outside the units you command.".to_owned());
    }
    let actor = Actor {
        user: actor,
        admin: false,
    };
    let handle = |member: &str| {
        users
            .by_id(member)
            .map(|u| u.handle.clone())
            .ok_or_else(|| "No such member.".to_owned())
    };
    match change {
        StructureChange::Place {
            member,
            unit: Some(unit),
            role,
        } => {
            let seat = match role {
                Some(r) => seat_for(*r)?,
                None => first_free_seat(&structure, unit)?,
            };
            event.seat(actor, member, unit, seat, &handle(member)?)
        }
        StructureChange::Place {
            member, unit: None, ..
        } => event.unseat(actor, member),
        StructureChange::SetLead {
            unit,
            member,
            on: true,
        } => event.set_lead(actor, unit, Some(member.as_str()), &handle(member)?),
        StructureChange::SetLead {
            unit,
            member,
            on: false,
        } => {
            if event.unit(unit).and_then(|u| u.lead.as_deref()) != Some(member.as_str()) {
                return Err("They do not lead that unit.".to_owned());
            }
            event.set_lead(actor, unit, None, "")
        }
        _ => Err("Make that change in the CIC portal.".to_owned()),
    }
}
