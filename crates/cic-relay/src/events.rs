//! Hosted events in the account model (plan section 10, as revised in 10.11 and approved):
//! sign-up, one tree of units, roles, members and bans, all by user id. A fleet key never
//! appears here; the fleet port maps user ids to keys through each account's binding.
//!
//! The tree: event > fleet | wing | ground; a fleet holds ships, a wing squadrons, a ground
//! force squads; a squadron holds one ship per pilot, made when the pilot is added and named
//! after them. Each member sits in at most one ship or squad (none: Unassigned). Lead roles sit
//! on units; a captain, squad commander or squadron commander must sit in the unit they lead,
//! and losing the seat leaves the role unfilled.
//!
//! An event is scheduled (a start and a length) or always on (no end, never cleared, members
//! land in its Org squad when they join). A scheduled event may repeat: when it ends, the next
//! occurrence is made from its [`Plan`], and only that one exists ahead.
//!
//! Pure data and rules: the caller passes the time and the acting user, and saves the file.

use std::collections::BTreeSet;
use std::io;

use fleet_proto::structure::{self as proto, is_name};
use serde::{Deserialize, Serialize};

use crate::clock::{DAY_MS, HOUR_MS};
use crate::codes::Codes;
use crate::store::Store;
use crate::token;

pub const EVENTS_FILE: &str = "events.json";
pub const SCHEMA_VERSION: u32 = 2;
/// Event data is deleted this long after the event ends.
/// How long an ended event is kept by default; `ended_event_days` in the config changes it.
pub const KEEP_AFTER_END_MS: i64 = 7 * DAY_MS;
pub const MAX_DESCRIPTION: usize = 500;
/// fleet-proto's cap, so every event can go over the wire.
pub const MAX_UNITS: usize = proto::MAX_UNITS;
pub const MAX_MEMBERS: usize = 2000;
/// How long an event is expected to run, from its start.
pub const LENGTH_HOURS: std::ops::RangeInclusive<u32> = 1..=24;
pub const DEFAULT_LENGTH_HOURS: u32 = 3;
/// Days between occurrences of a repeating event.
pub const REPEAT_DAYS: std::ops::RangeInclusive<u32> = 1..=90;
/// How many times a repeating event that ends runs, the first included.
pub const REPEAT_TIMES: std::ops::RangeInclusive<u32> = 2..=100;
/// The name of the ground force and squad an always-on event is made with.
pub const ORG_UNIT: &str = "Org";
/// How far ahead an always-on event says it ends, renewed each time it is asked, so clients
/// that expect an end see one that never comes.
pub const ALWAYS_ON_AHEAD_MS: i64 = 365 * DAY_MS;

fn length_problem() -> String {
    format!(
        "The length must be {} to {} hours.",
        LENGTH_HOURS.start(),
        LENGTH_HOURS.end()
    )
}

/// Hours from the form, within [`LENGTH_HOURS`].
pub fn parse_length(text: &str) -> Result<u32, String> {
    text.trim()
        .parse()
        .ok()
        .filter(|h| LENGTH_HOURS.contains(h))
        .ok_or_else(length_problem)
}

/// The length of an event saved with an end instead: whole hours, rounded up, within
/// [`LENGTH_HOURS`]; [`DEFAULT_LENGTH_HOURS`] without an end.
pub fn length_from_end(start_ms: i64, end_ms: Option<i64>) -> u32 {
    let Some(end_ms) = end_ms else {
        return DEFAULT_LENGTH_HOURS;
    };
    let span = end_ms.saturating_sub(start_ms);
    let hours = span.div_euclid(HOUR_MS) + i64::from(span.rem_euclid(HOUR_MS) != 0);
    let (lo, hi) = (
        i64::from(*LENGTH_HOURS.start()),
        i64::from(*LENGTH_HOURS.end()),
    );
    u32::try_from(hours.clamp(lo, hi)).unwrap_or(DEFAULT_LENGTH_HOURS)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EventState {
    /// Being set up: only its admins see it.
    Draft,
    /// Members sign up, and on the day connect.
    Open,
    /// No sign-ups or connections; kept until cleared.
    Closed,
}

impl EventState {
    pub fn proto(self) -> proto::EventState {
        match self {
            Self::Draft => proto::EventState::Draft,
            Self::Open => proto::EventState::Open,
            Self::Closed => proto::EventState::Closed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnitKind {
    Fleet,
    Wing,
    Ground,
    Ship,
    Squadron,
    Squad,
}

impl UnitKind {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "fleet" => Self::Fleet,
            "wing" => Self::Wing,
            "ground" => Self::Ground,
            "ship" => Self::Ship,
            "squadron" => Self::Squadron,
            "squad" => Self::Squad,
            _ => return None,
        })
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Fleet => "fleet",
            Self::Wing => "wing",
            Self::Ground => "ground",
            Self::Ship => "ship",
            Self::Squadron => "squadron",
            Self::Squad => "squad",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Fleet => "Fleet",
            Self::Wing => "Wing",
            Self::Ground => "Ground",
            Self::Ship => "Ship",
            Self::Squadron => "Squadron",
            Self::Squad => "Squad",
        }
    }

    pub fn proto(self) -> proto::UnitKind {
        match self {
            Self::Fleet => proto::UnitKind::Fleet,
            Self::Wing => proto::UnitKind::Wing,
            Self::Ground => proto::UnitKind::Ground,
            Self::Ship => proto::UnitKind::Ship,
            Self::Squadron => proto::UnitKind::Squadron,
            Self::Squad => proto::UnitKind::Squad,
        }
    }

    pub fn top_level(self) -> bool {
        matches!(self, Self::Fleet | Self::Wing | Self::Ground)
    }

    /// A unit whose lead manages everything under it.
    fn commands(self) -> bool {
        !matches!(self, Self::Ship)
    }
}

/// Every role, highest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Admiral,
    FleetCommander,
    WingCommander,
    GroundCommander,
    SquadronCommander,
    SquadCommander,
    Captain,
    Pilot,
    Copilot,
    Crew,
    Soldier,
}

impl Role {
    pub const ALL: [Self; 11] = [
        Self::Admiral,
        Self::FleetCommander,
        Self::WingCommander,
        Self::GroundCommander,
        Self::SquadronCommander,
        Self::SquadCommander,
        Self::Captain,
        Self::Pilot,
        Self::Copilot,
        Self::Crew,
        Self::Soldier,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Admiral => "admiral",
            Self::FleetCommander => "fleet_commander",
            Self::WingCommander => "wing_commander",
            Self::GroundCommander => "ground_commander",
            Self::SquadronCommander => "squadron_commander",
            Self::SquadCommander => "squad_commander",
            Self::Captain => "captain",
            Self::Pilot => "pilot",
            Self::Copilot => "copilot",
            Self::Crew => "crew",
            Self::Soldier => "soldier",
        }
    }

    pub fn proto(self) -> fleet_proto::Role {
        use fleet_proto::Role as P;
        match self {
            Self::Admiral => P::Admiral,
            Self::FleetCommander => P::FleetCommander,
            Self::WingCommander => P::WingCommander,
            Self::GroundCommander => P::GroundCommander,
            Self::SquadronCommander => P::SquadronCommander,
            Self::SquadCommander => P::SquadCommander,
            Self::Captain => P::Captain,
            Self::Pilot => P::Pilot,
            Self::Copilot => P::Copilot,
            Self::Crew => P::Crew,
            Self::Soldier => P::Soldier,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Admiral => "Admiral",
            Self::FleetCommander => "Fleet Commander",
            Self::WingCommander => "Wing Commander",
            Self::GroundCommander => "Ground Commander",
            Self::SquadronCommander => "Squadron Commander",
            Self::SquadCommander => "Squad Commander",
            Self::Captain => "Captain",
            Self::Pilot => "Pilot",
            Self::Copilot => "Copilot",
            Self::Crew => "Crew",
            Self::Soldier => "Soldier",
        }
    }
}

/// Where a member sits in their ship or squad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Seat {
    Pilot,
    Copilot,
    Crew,
    Soldier,
}

impl Seat {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "pilot" => Self::Pilot,
            "copilot" => Self::Copilot,
            "crew" => Self::Crew,
            "soldier" => Self::Soldier,
            _ => return None,
        })
    }

    pub fn role(self) -> Role {
        match self {
            Self::Pilot => Role::Pilot,
            Self::Copilot => Role::Copilot,
            Self::Crew => Role::Crew,
            Self::Soldier => Role::Soldier,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Unit {
    pub id: String,
    pub kind: UnitKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// The user holding the unit's lead role. For a squadron's ship, its pilot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<String>,
}

/// How a member came into the event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum JoinVia {
    /// Signed up from the list of published events.
    List,
    /// The event code of this generation.
    Code { generation: u32 },
    /// Added by an admin or the admiral, with this user id.
    Added { by: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub user: String,
    /// A ship or a squad; `None` is Unassigned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat: Option<Seat>,
    pub joined_ms: i64,
    pub via: JoinVia,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ban {
    pub user: String,
    pub by: String,
    pub banned_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub start_ms: i64,
    /// Hours it is expected to run; it ends about [`Event::end_ms`]. 0 only before
    /// [`EventsFile::migrate`].
    #[serde(default)]
    pub length_hours: u32,
    /// The end saved before events had a length; kept in the file, not used.
    #[serde(default, rename = "endMs", skip_serializing_if = "Option::is_none")]
    pub old_end_ms: Option<i64>,
    pub state: EventState,
    /// Published: any CIC member may sign up from the list. Unlisted: by code or by an admin.
    pub listed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admiral: Option<String>,
    #[serde(default)]
    pub units: Vec<Unit>,
    #[serde(default)]
    pub members: Vec<Member>,
    #[serde(default)]
    pub bans: Vec<Ban>,
    #[serde(default)]
    pub code: Codes,
    pub created_ms: i64,
    #[serde(default)]
    pub next_id: u32,
    /// Has no end and is never cleared; members join and leave at any time.
    #[serde(default, skip_serializing_if = "is_false")]
    pub always_on: bool,
    /// Where members of an always-on event land when they join.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<Repeat>,
}

fn is_false(b: &bool) -> bool {
    !b
}

/// How an event repeats. Only the current occurrence carries it: when that one ends, the next
/// is made and the repeat moves to it, so at most one future occurrence exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Repeat {
    pub every_days: u32,
    /// Occurrences in all, the first included; `None` repeats until stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub times: Option<u32>,
    /// Which occurrence this event is, from 1.
    pub nth: u32,
    /// Members, seats, leads and the admiral carry over to the next occurrence.
    #[serde(default)]
    pub keep_members: bool,
    /// The admin who set it, recorded as who added carried-over members.
    pub by: String,
}

impl Repeat {
    pub fn problems(&self) -> Vec<String> {
        let mut p = Vec::new();
        if !REPEAT_DAYS.contains(&self.every_days) {
            p.push(format!(
                "An event repeats every {} to {} days.",
                REPEAT_DAYS.start(),
                REPEAT_DAYS.end()
            ));
        }
        if self.times.is_some_and(|t| !REPEAT_TIMES.contains(&t)) {
            p.push(format!(
                "A repeat that ends runs {} to {} times.",
                REPEAT_TIMES.start(),
                REPEAT_TIMES.end()
            ));
        }
        p
    }

    /// "every week, 2 of 5" and the like, for people.
    pub fn text(&self) -> String {
        let every = match self.every_days {
            1 => "every day".to_owned(),
            7 => "every week".to_owned(),
            14 => "every 2 weeks".to_owned(),
            n => format!("every {n} days"),
        };
        match self.times {
            Some(t) => format!("{every}, occurrence {} of {t}", self.nth),
            None => format!("{every}, occurrence {}, no end", self.nth),
        }
    }
}

/// What carries from an event to a new one made from it (a template or the next occurrence):
/// its units, and only if asked its members, seats, leads and admiral. Codes and bans never
/// carry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    #[serde(default)]
    pub units: Vec<Unit>,
    #[serde(default)]
    pub members: Vec<Member>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admiral: Option<String>,
    #[serde(default)]
    pub next_id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_unit: Option<String>,
}

impl Plan {
    /// Takes a deleted account out, with every role it held.
    pub fn drop_user(&mut self, user: &str) {
        let mut ev = self.event_shell();
        ev.drop_member(user);
        *self = Plan {
            units: ev.units,
            members: ev.members,
            admiral: ev.admiral,
            next_id: ev.next_id,
            join_unit: ev.join_unit,
        };
    }

    fn event_shell(&self) -> Event {
        Event {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            start_ms: 0,
            length_hours: DEFAULT_LENGTH_HOURS,
            old_end_ms: None,
            state: EventState::Draft,
            listed: false,
            admiral: self.admiral.clone(),
            units: self.units.clone(),
            members: self.members.clone(),
            bans: Vec::new(),
            code: Codes::default(),
            created_ms: 0,
            next_id: self.next_id,
            always_on: false,
            join_unit: self.join_unit.clone(),
            repeat: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventsFile {
    pub schema_version: u32,
    pub events: Vec<Event>,
}

impl Default for EventsFile {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            events: Vec::new(),
        }
    }
}

/// Who is acting, and whether they are a server admin.
#[derive(Debug, Clone, Copy)]
pub struct Actor<'a> {
    pub user: &'a str,
    pub admin: bool,
}

/// What an actor may do in one event, highest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Power {
    Admin,
    Admiral,
    /// Leads at least one unit that commands (fleet, wing, ground, squadron or squad).
    Commander,
    Member,
    None,
}

/// What an admin enters for an event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventDetails {
    pub name: String,
    pub description: String,
    pub start_ms: i64,
    pub length_hours: u32,
    pub listed: bool,
}

impl EventDetails {
    pub fn problems(&self) -> Vec<String> {
        let mut p = Vec::new();
        if !is_name(self.name.trim()) {
            p.push("The name must be 1 to 40 characters, without < or >.".to_owned());
        }
        if self.description.chars().count() > MAX_DESCRIPTION {
            p.push(format!(
                "The description must be at most {MAX_DESCRIPTION} characters."
            ));
        }
        if !LENGTH_HOURS.contains(&self.length_hours) {
            p.push(length_problem());
        }
        p
    }
}

type Done = Result<String, String>;

/// One row of a batch seating: who, where, and their handle for the messages.
#[derive(Debug, Clone, Copy)]
pub struct SeatRow<'a> {
    /// Its row on the form, from 1, for the messages.
    pub row: usize,
    pub user: &'a str,
    pub unit: &'a str,
    pub seat: Seat,
    pub handle: &'a str,
}

/// The most rows one batch seating takes.
pub const MAX_SEAT_ROWS: usize = 20;

fn name_ok(name: &str) -> Result<String, String> {
    let name = name.trim();
    if is_name(name) {
        Ok(name.to_owned())
    } else {
        Err("A name must be 1 to 40 characters, without < or >.".to_owned())
    }
}

const NOT_YOURS: &str = "That is outside the units you command.";

impl Event {
    /// When the event is expected to end: the start plus its length. An always-on event has
    /// no end; see [`Event::reported_end_ms`].
    pub fn end_ms(&self) -> i64 {
        self.start_ms + i64::from(self.length_hours) * HOUR_MS
    }

    /// The end shown to clients that expect one: for an always-on event, a year from `now_ms`.
    pub fn reported_end_ms(&self, now_ms: i64) -> i64 {
        if self.always_on {
            now_ms + ALWAYS_ON_AHEAD_MS
        } else {
            self.end_ms()
        }
    }

    /// Whether the event has ended by `now_ms`; an always-on event never does.
    pub fn ended(&self, now_ms: i64) -> bool {
        !self.always_on && now_ms >= self.end_ms()
    }

    /// This event's units, and with `keep_members` its people and their places, for a new
    /// event made from it.
    pub fn plan(&self, keep_members: bool) -> Plan {
        let mut copy = self.clone();
        if !keep_members {
            copy.members.clear();
            copy.admiral = None;
        }
        copy.tidy();
        Plan {
            units: copy.units,
            members: copy.members,
            admiral: copy.admiral,
            next_id: copy.next_id,
            join_unit: copy.join_unit,
        }
    }

    /// Sets or stops the repeat; only a server admin does this, and not on an always-on event.
    pub fn set_repeat(&mut self, actor: Actor, repeat: Option<Repeat>) -> Done {
        if !actor.admin {
            return Err("Only an admin sets an event to repeat.".to_owned());
        }
        let Some(repeat) = repeat else {
            return Ok(if self.repeat.take().is_some() {
                "The event no longer repeats.".to_owned()
            } else {
                "The event does not repeat.".to_owned()
            });
        };
        if self.always_on {
            return Err("An always-on event does not repeat.".to_owned());
        }
        let problems = repeat.problems();
        if !problems.is_empty() {
            return Err(problems.join(" "));
        }
        let nth = self.repeat.as_ref().map_or(1, |r| r.nth);
        if repeat.times.is_some_and(|t| t < nth) {
            return Err(format!(
                "This is already occurrence {nth}; choose at least {nth} times."
            ));
        }
        self.repeat = Some(Repeat { nth, ..repeat });
        Ok("Repeat saved. The next occurrence is made when this one ends.".to_owned())
    }

    pub fn member(&self, user: &str) -> Option<&Member> {
        self.members.iter().find(|m| m.user == user)
    }

    fn member_mut(&mut self, user: &str) -> Option<&mut Member> {
        self.members.iter_mut().find(|m| m.user == user)
    }

    pub fn is_banned(&self, user: &str) -> bool {
        self.bans.iter().any(|b| b.user == user)
    }

    pub fn unit(&self, id: &str) -> Option<&Unit> {
        self.units.iter().find(|u| u.id == id)
    }

    pub fn children(&self, id: Option<&str>) -> impl Iterator<Item = &Unit> {
        self.units.iter().filter(move |u| u.parent.as_deref() == id)
    }

    /// `id` and every unit under it.
    pub fn subtree(&self, id: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut todo = vec![id.to_owned()];
        while let Some(next) = todo.pop() {
            if self.unit(&next).is_some() && out.insert(next.clone()) {
                todo.extend(self.children(Some(&next)).map(|u| u.id.clone()));
            }
        }
        out
    }

    /// `id` and the units above it, nearest first.
    pub fn ancestry(&self, id: &str) -> Vec<&Unit> {
        let mut out = Vec::new();
        let mut at = self.unit(id);
        while let Some(u) = at {
            if out.len() > self.units.len() {
                break;
            }
            out.push(u);
            at = u.parent.as_deref().and_then(|p| self.unit(p));
        }
        out
    }

    /// A ship in a squadron, rather than in a fleet.
    pub fn is_squadron_ship(&self, unit: &Unit) -> bool {
        unit.kind == UnitKind::Ship
            && unit
                .parent
                .as_deref()
                .and_then(|p| self.unit(p))
                .is_some_and(|p| p.kind == UnitKind::Squadron)
    }

    /// The role a unit's lead holds.
    pub fn lead_role(&self, unit: &Unit) -> Role {
        match unit.kind {
            UnitKind::Fleet => Role::FleetCommander,
            UnitKind::Wing => Role::WingCommander,
            UnitKind::Ground => Role::GroundCommander,
            UnitKind::Squadron => Role::SquadronCommander,
            UnitKind::Squad => Role::SquadCommander,
            UnitKind::Ship if self.is_squadron_ship(unit) => Role::Pilot,
            UnitKind::Ship => Role::Captain,
        }
    }

    /// Every role `user` holds here, highest first.
    pub fn roles_of(&self, user: &str) -> Vec<Role> {
        let mut roles = BTreeSet::new();
        if self.admiral.as_deref() == Some(user) {
            roles.insert(Role::Admiral);
        }
        for u in &self.units {
            if u.lead.as_deref() == Some(user) {
                roles.insert(self.lead_role(u));
            }
        }
        if let Some(seat) = self.member(user).and_then(|m| m.seat) {
            roles.insert(seat.role());
        }
        roles.into_iter().collect()
    }

    pub fn top_role(&self, user: &str) -> Option<Role> {
        self.roles_of(user).into_iter().next()
    }

    /// Whether `user` holds any lead role: the admiral, or a unit's lead.
    pub fn leads_anything(&self, user: &str) -> bool {
        self.admiral.as_deref() == Some(user)
            || self.units.iter().any(|u| u.lead.as_deref() == Some(user))
    }

    /// The Unassigned bucket: members in no ship or squad who lead nothing.
    pub fn unassigned(&self) -> impl Iterator<Item = &Member> {
        self.members
            .iter()
            .filter(|m| m.unit.is_none() && !self.leads_anything(&m.user))
    }

    pub fn power(&self, actor: Actor) -> Power {
        if actor.admin {
            Power::Admin
        } else if self.admiral.as_deref() == Some(actor.user) {
            Power::Admiral
        } else if self
            .units
            .iter()
            .any(|u| u.kind.commands() && u.lead.as_deref() == Some(actor.user))
        {
            Power::Commander
        } else if self.member(actor.user).is_some() {
            Power::Member
        } else {
            Power::None
        }
    }

    /// Whether `actor` runs the event: an admin or its admiral.
    pub fn runs_event(&self, actor: Actor) -> bool {
        self.power(actor) <= Power::Admiral
    }

    /// Whether `actor` commands `unit`: the admin, the admiral, or the lead of a commanding
    /// unit at or above it.
    pub fn commands(&self, actor: Actor, unit: &str) -> bool {
        self.runs_event(actor)
            || self
                .ancestry(unit)
                .iter()
                .any(|u| u.kind.commands() && u.lead.as_deref() == Some(actor.user))
    }

    /// Whether `actor` may add, rename or remove `unit`, or set its lead: they command the
    /// unit above it (the event, for a fleet, wing or ground).
    pub fn commands_parent(&self, actor: Actor, unit: &Unit) -> bool {
        match &unit.parent {
            None => self.runs_event(actor),
            Some(p) => self.commands(actor, p),
        }
    }

    /// Whether `actor` may move `user` out of where they sit now.
    fn may_move(&self, actor: Actor, user: &str) -> bool {
        match self.member(user).and_then(|m| m.unit.as_deref()) {
            None => true,
            Some(unit) => self.commands(actor, unit),
        }
    }

    /// This event as fleet-proto's [`proto::EventStructure`], the one source of the visibility
    /// rules: the fleet port sends it, and the portal asks it who sees what. A squadron ship's
    /// lead here is its pilot; there it is the Pilot seat, and only a fleet's ship has a lead.
    pub fn structure(&self) -> proto::EventStructure {
        let units = self
            .units
            .iter()
            .map(|u| proto::Unit {
                id: u.id.clone(),
                kind: u.kind.proto(),
                name: u.name.clone(),
                parent: u.parent.clone(),
                lead: if self.is_squadron_ship(u) {
                    Vec::new()
                } else {
                    u.lead.iter().cloned().collect()
                },
                seats: self
                    .members
                    .iter()
                    .filter(|m| m.unit.as_deref() == Some(u.id.as_str()))
                    .filter_map(|m| {
                        m.seat.map(|seat| proto::Seat {
                            member: m.user.clone(),
                            role: seat.role().proto(),
                        })
                    })
                    .collect(),
            })
            .collect();
        proto::EventStructure {
            event: proto::EventInfo {
                id: self.id.clone(),
                name: self.name.clone(),
                state: self.state.proto(),
            },
            admiral: self.admiral.clone(),
            units,
            unassigned: self.unassigned().map(|m| m.user.clone()).collect(),
        }
    }

    /// The units `viewer` sees, by fleet-proto's rules.
    pub fn visible_units(&self, viewer: &str) -> BTreeSet<String> {
        self.structure().visible_units(viewer)
    }

    /// Whether the fleet port relays `sender`'s card to `viewer`, by fleet-proto's rules. An
    /// Unassigned member's card reaches nobody else, not even the admiral. Nobody is sent
    /// their own card back.
    pub fn may_see(&self, viewer: &str, sender: &str) -> bool {
        viewer != sender && self.structure().can_see_card(viewer, sender)
    }

    fn new_id(&mut self) -> String {
        loop {
            self.next_id += 1;
            let id = format!("u{}", self.next_id);
            if self.unit(&id).is_none() {
                return id;
            }
        }
    }

    /// Repairs every rule after a change: members only in seats that exist, leads only held by
    /// members who sit where the role needs, squadron ships only while they have a pilot.
    fn tidy(&mut self) {
        let members: BTreeSet<String> = self.members.iter().map(|m| m.user.clone()).collect();
        if self.admiral.as_ref().is_some_and(|a| !members.contains(a)) {
            self.admiral = None;
        }
        let ids: BTreeSet<String> = self.units.iter().map(|u| u.id.clone()).collect();
        for m in &mut self.members {
            if m.unit.as_ref().is_some_and(|u| !ids.contains(u)) {
                m.unit = None;
            }
            if m.unit.is_none() {
                m.seat = None;
            }
        }
        // A squadron's ship lives as long as its pilot sits in it.
        let squadron_ships: Vec<String> = self
            .units
            .iter()
            .filter(|u| self.is_squadron_ship(u))
            .map(|u| u.id.clone())
            .collect();
        for ship in squadron_ships {
            let pilot = self
                .members
                .iter()
                .find(|m| m.unit.as_deref() == Some(&ship) && m.seat == Some(Seat::Pilot))
                .map(|m| m.user.clone());
            match pilot {
                Some(p) => {
                    if let Some(u) = self.units.iter_mut().find(|u| u.id == ship) {
                        u.lead = Some(p);
                    }
                }
                None => {
                    self.units.retain(|u| u.id != ship);
                    for m in &mut self.members {
                        if m.unit.as_deref() == Some(&ship) {
                            m.unit = None;
                            m.seat = None;
                        }
                    }
                }
            }
        }
        let seated = |user: &str, unit: &str, seat: Option<Seat>| {
            self.members.iter().any(|m| {
                m.user == user
                    && m.unit.as_deref() == Some(unit)
                    && seat.is_none_or(|s| m.seat == Some(s))
            })
        };
        let mut clear = Vec::new();
        for u in &self.units {
            let Some(lead) = &u.lead else { continue };
            let keep = members.contains(lead)
                && match u.kind {
                    UnitKind::Fleet | UnitKind::Wing | UnitKind::Ground => true,
                    UnitKind::Ship | UnitKind::Squad => seated(lead, &u.id, None),
                    UnitKind::Squadron => self
                        .children(Some(&u.id))
                        .any(|ship| seated(lead, &ship.id, Some(Seat::Pilot))),
                };
            if !keep {
                clear.push(u.id.clone());
            }
        }
        for u in &mut self.units {
            if clear.contains(&u.id) {
                u.lead = None;
            }
        }
    }

    /// Takes `user` out of their seat (to Unassigned); leads they held there go with it.
    fn vacate(&mut self, user: &str) {
        if let Some(m) = self.member_mut(user) {
            m.unit = None;
            m.seat = None;
        }
    }

    /// Seats `user` in `unit`: a ship (pilot, copilot or crew; a squadron's ship takes a pilot
    /// and an optional copilot only), a squadron (as the pilot of a new ship named after them),
    /// or a squad (as a soldier). A ship has one pilot and one copilot: whoever held the seat
    /// becomes crew, or Unassigned on a squadron's ship.
    fn place(&mut self, user: &str, unit: &str, seat: Seat, handle: &str) -> Result<(), String> {
        let target = self.unit(unit).ok_or("No such unit.")?.clone();
        let squadron_ship = self.is_squadron_ship(&target);
        let (unit, seat) = match (target.kind, seat) {
            (UnitKind::Squadron, Seat::Pilot) => {
                if self.units.len() >= MAX_UNITS {
                    return Err("This event has too many units.".to_owned());
                }
                self.vacate(user);
                let id = self.new_id();
                self.units.push(Unit {
                    id: id.clone(),
                    kind: UnitKind::Ship,
                    name: handle.to_owned(),
                    parent: Some(target.id.clone()),
                    lead: Some(user.to_owned()),
                });
                (id, Seat::Pilot)
            }
            (UnitKind::Squadron, _) => {
                return Err("A squadron takes pilots; each gets their own ship.".to_owned());
            }
            (UnitKind::Ship, Seat::Copilot) if squadron_ship => (target.id.clone(), seat),
            (UnitKind::Ship, _) if squadron_ship => {
                return Err(
                    "A squadron's ship has its pilot and an optional copilot only.".to_owned(),
                );
            }
            (UnitKind::Ship, Seat::Pilot | Seat::Copilot | Seat::Crew) => (target.id.clone(), seat),
            (UnitKind::Squad, Seat::Soldier) => (target.id.clone(), seat),
            (UnitKind::Ship, Seat::Soldier) => return Err("A ship has no soldiers.".to_owned()),
            (UnitKind::Squad, _) => return Err("A squad takes soldiers.".to_owned()),
            _ => return Err("Members sit in a ship or a squad.".to_owned()),
        };
        if matches!(seat, Seat::Pilot | Seat::Copilot) {
            for m in &mut self.members {
                if m.user != user && m.unit.as_deref() == Some(&unit) && m.seat == Some(seat) {
                    if squadron_ship {
                        m.unit = None;
                        m.seat = None;
                    } else {
                        m.seat = Some(Seat::Crew);
                    }
                }
            }
        }
        let m = self.member_mut(user).ok_or("Not a member of this event.")?;
        m.unit = Some(unit);
        m.seat = Some(seat);
        Ok(())
    }

    /// The seat a member gets by choosing a unit themselves.
    fn default_seat(&self, unit: &Unit) -> Result<Seat, String> {
        match unit.kind {
            UnitKind::Ship if !self.is_squadron_ship(unit) => Ok(Seat::Crew),
            UnitKind::Squadron => Ok(Seat::Pilot),
            UnitKind::Squad => Ok(Seat::Soldier),
            _ => Err("Choose a ship, a squadron or a squad.".to_owned()),
        }
    }

    /// The units a member may choose for themselves: fleet ships, squadrons and squads.
    pub fn choosable(&self) -> impl Iterator<Item = &Unit> {
        self.units.iter().filter(|u| self.default_seat(u).is_ok())
    }

    // Changes by an actor. Each checks the actor's power, and the caller saves on success.

    pub fn add_unit(
        &mut self,
        actor: Actor,
        kind: UnitKind,
        name: &str,
        parent: Option<&str>,
    ) -> Result<String, String> {
        let name = name_ok(name)?;
        let parent_kind = parent.and_then(|p| self.unit(p)).map(|p| p.kind);
        let ok = matches!(
            (kind, parent_kind),
            (UnitKind::Fleet | UnitKind::Wing | UnitKind::Ground, None)
                | (UnitKind::Ship, Some(UnitKind::Fleet))
                | (UnitKind::Squadron, Some(UnitKind::Wing))
                | (UnitKind::Squad, Some(UnitKind::Ground))
        ) && (parent.is_none() == parent_kind.is_none());
        if !ok {
            return Err("Fleets, wings and ground forces sit in the event; ships in a fleet, squadrons in a wing, squads in a ground force.".to_owned());
        }
        let allowed = match parent {
            None => self.runs_event(actor),
            Some(p) => self.commands(actor, p),
        };
        if !allowed {
            return Err(NOT_YOURS.to_owned());
        }
        if self.units.len() >= MAX_UNITS {
            return Err("This event has too many units.".to_owned());
        }
        let id = self.new_id();
        self.units.push(Unit {
            id: id.clone(),
            kind,
            name,
            parent: parent.map(str::to_owned),
            lead: None,
        });
        Ok(id)
    }

    pub fn rename_unit(&mut self, actor: Actor, id: &str, name: &str) -> Done {
        let name = name_ok(name)?;
        let unit = self.unit(id).ok_or("No such unit.")?;
        if !self.commands_parent(actor, unit) {
            return Err(NOT_YOURS.to_owned());
        }
        if let Some(u) = self.units.iter_mut().find(|u| u.id == id) {
            u.name = name;
        }
        Ok("Renamed.".to_owned())
    }

    /// Removes a unit and everything under it; its members go to Unassigned.
    pub fn remove_unit(&mut self, actor: Actor, id: &str) -> Done {
        let unit = self.unit(id).ok_or("No such unit.")?;
        if !self.commands_parent(actor, unit) {
            return Err(NOT_YOURS.to_owned());
        }
        let gone = self.subtree(id);
        self.units.retain(|u| !gone.contains(&u.id));
        self.tidy();
        Ok("Removed; its members are Unassigned.".to_owned())
    }

    /// Sets or clears a unit's lead (commander or captain). A captain or squad commander is
    /// seated in their unit, a squadron commander given a ship in it, if not there already.
    pub fn set_lead(&mut self, actor: Actor, unit: &str, user: Option<&str>, handle: &str) -> Done {
        let u = self.unit(unit).ok_or("No such unit.")?.clone();
        if self.is_squadron_ship(&u) {
            return Err("A squadron ship's lead is its pilot.".to_owned());
        }
        if !self.commands_parent(actor, &u) {
            return Err(NOT_YOURS.to_owned());
        }
        let role = self.lead_role(&u).label();
        let Some(user) = user else {
            if let Some(x) = self.units.iter_mut().find(|x| x.id == unit) {
                x.lead = None;
            }
            return Ok(format!("{role}: role unfilled."));
        };
        let m = self
            .member(user)
            .ok_or("Not a member of this event.")?
            .clone();
        let here = |e: &Self| match u.kind {
            UnitKind::Ship | UnitKind::Squad => m.unit.as_deref() == Some(unit),
            UnitKind::Squadron => {
                m.seat == Some(Seat::Pilot)
                    && m.unit
                        .as_deref()
                        .and_then(|s| e.unit(s))
                        .is_some_and(|s| s.parent.as_deref() == Some(unit))
            }
            _ => true,
        };
        if !here(self) {
            if !self.may_move(actor, user) {
                return Err("They sit in a unit you do not command.".to_owned());
            }
            let seat = match u.kind {
                UnitKind::Ship => Seat::Crew,
                UnitKind::Squad => Seat::Soldier,
                _ => Seat::Pilot,
            };
            self.place(user, unit, seat, handle)?;
        }
        if let Some(x) = self.units.iter_mut().find(|x| x.id == unit) {
            x.lead = Some(user.to_owned());
        }
        self.tidy();
        Ok(format!("{role} set."))
    }

    /// Seats a member, by an admiral or a commander over both where they sit now and where
    /// they go.
    pub fn seat(&mut self, actor: Actor, user: &str, unit: &str, seat: Seat, handle: &str) -> Done {
        if self.member(user).is_none() {
            return Err("Not a member of this event.".to_owned());
        }
        if !self.commands(actor, unit) || !self.may_move(actor, user) {
            return Err(NOT_YOURS.to_owned());
        }
        self.place(user, unit, seat, handle)?;
        self.tidy();
        Ok(format!("{} seated as {}.", handle, seat.role().label()))
    }

    /// Seats several members at once, all or none: every row is checked first (no member
    /// twice, no fixed ship seat twice), then each is seated in order on a copy, and the copy
    /// is kept only if every row worked. An error names its row and member.
    pub fn seat_many(&mut self, actor: Actor, rows: &[SeatRow]) -> Done {
        if rows.is_empty() {
            return Err("Choose a member first; nobody was moved.".to_owned());
        }
        let failed = |r: &SeatRow, why: &str| {
            Err(format!(
                "Row {} ({}): {why} Nobody was moved.",
                r.row, r.handle
            ))
        };
        let mut members = BTreeSet::new();
        let mut fixed = BTreeSet::new();
        for r in rows {
            if !members.insert(r.user) {
                return failed(r, "they are in another row too.");
            }
            let ship = self.unit(r.unit).is_some_and(|u| u.kind == UnitKind::Ship);
            if ship
                && matches!(r.seat, Seat::Pilot | Seat::Copilot)
                && !fixed.insert((r.unit, r.seat.role()))
            {
                return failed(
                    r,
                    &format!(
                        "another row takes the same {} seat.",
                        r.seat.role().label().to_ascii_lowercase()
                    ),
                );
            }
        }
        let mut trial = self.clone();
        let mut done = Vec::new();
        for r in rows {
            if let Err(e) = trial.seat(actor, r.user, r.unit, r.seat, r.handle) {
                return failed(r, &e);
            }
            done.push(format!("{} as {}", r.handle, r.seat.role().label()));
        }
        *self = trial;
        Ok(format!("Seated {}: {}.", done.len(), done.join(", ")))
    }

    /// Moves a member back to Unassigned.
    pub fn unseat(&mut self, actor: Actor, user: &str) -> Done {
        let m = self.member(user).ok_or("Not a member of this event.")?;
        if m.unit.is_none() {
            return Ok("Already Unassigned.".to_owned());
        }
        if !self.may_move(actor, user) {
            return Err(NOT_YOURS.to_owned());
        }
        self.vacate(user);
        self.tidy();
        Ok("Moved to Unassigned.".to_owned())
    }

    /// A member choosing their own unit, while they are Unassigned.
    pub fn choose(&mut self, user: &str, unit: &str, handle: &str) -> Done {
        let m = self
            .member(user)
            .ok_or("You are not signed up for this event.")?;
        if m.unit.is_some() {
            return Err(
                "You already have a place. Ask your commander or the admiral to move you."
                    .to_owned(),
            );
        }
        let u = self.unit(unit).ok_or("No such unit.")?;
        let seat = self.default_seat(u)?;
        self.place(user, unit, seat, handle)?;
        self.tidy();
        Ok("Your unit is set.".to_owned())
    }

    /// Whether `user` may sign up now, from the list (`by_code` false) or with the code.
    pub fn sign_up_problem(&self, user: &str, by_code: bool) -> Option<&'static str> {
        if self.state != EventState::Open {
            Some("This event is not open for sign-up.")
        } else if !self.listed && !by_code {
            Some("This event takes sign-ups by its code only.")
        } else if self.is_banned(user) {
            Some("You cannot sign up for this event.")
        } else if self.member(user).is_some() {
            Some("You are already signed up.")
        } else if self.members.len() >= MAX_MEMBERS {
            Some("This event is full.")
        } else {
            None
        }
    }

    /// Signs `user` up, Unassigned or in the unit they chose.
    pub fn sign_up(
        &mut self,
        user: &str,
        unit: Option<&str>,
        via: JoinVia,
        handle: &str,
        now_ms: i64,
    ) -> Done {
        if let Some(problem) = self.sign_up_problem(user, !matches!(via, JoinVia::List)) {
            return Err(problem.to_owned());
        }
        self.members.push(Member {
            user: user.to_owned(),
            unit: None,
            seat: None,
            joined_ms: now_ms,
            via,
        });
        let join_unit = self
            .join_unit
            .clone()
            .filter(|u| self.always_on && self.unit(u).is_some());
        if unit.is_none()
            && let Some(unit) = join_unit
        {
            self.choose(user, &unit, handle)?;
            return Ok("Joined. Leave at any time.".to_owned());
        }
        match unit {
            Some(unit) => self
                .choose(user, unit, handle)
                .map(|_| "Signed up. Your commander or the admiral assigns roles.".to_owned()),
            None if self.choosable().next().is_none() => Ok(
                "Signed up as Unassigned. Choose a unit once there is one, or wait to be assigned."
                    .to_owned(),
            ),
            None => Ok(
                "Signed up as Unassigned. Choose a unit under Your sign-up below, or wait to be assigned."
                    .to_owned(),
            ),
        }
    }

    /// Adds a known user to the event (Unassigned), by the admin or the admiral.
    pub fn add_member(&mut self, actor: Actor, user: &str, now_ms: i64) -> Done {
        if !self.runs_event(actor) {
            return Err("Only an admin or the admiral adds people.".to_owned());
        }
        if self.member(user).is_some() {
            return Err("Already in this event.".to_owned());
        }
        if self.members.len() >= MAX_MEMBERS {
            return Err("This event is full.".to_owned());
        }
        self.bans.retain(|b| b.user != user);
        self.members.push(Member {
            user: user.to_owned(),
            unit: None,
            seat: None,
            joined_ms: now_ms,
            via: JoinVia::Added {
                by: actor.user.to_owned(),
            },
        });
        Ok("Added as Unassigned.".to_owned())
    }

    /// Takes `user` out of the event with every role there.
    pub fn drop_member(&mut self, user: &str) -> bool {
        let before = self.members.len();
        self.members.retain(|m| m.user != user);
        self.tidy();
        before != self.members.len()
    }

    /// Removes (or kicks: removes and bans) a member, by the admin or the admiral. The admiral
    /// cannot remove themselves.
    pub fn remove(&mut self, actor: Actor, user: &str, ban: bool, now_ms: i64) -> Done {
        if !self.runs_event(actor) {
            return Err("Only an admin or the admiral removes people.".to_owned());
        }
        if self.admiral.as_deref() == Some(user) {
            return Err("The admiral is replaced by an admin, not removed here.".to_owned());
        }
        let was = self.drop_member(user);
        if ban {
            if !self.is_banned(user) {
                self.bans.push(Ban {
                    user: user.to_owned(),
                    by: actor.user.to_owned(),
                    banned_ms: now_ms,
                });
            }
            Ok("Kicked: removed and banned from this event.".to_owned())
        } else if was {
            Ok("Removed. They can sign up again.".to_owned())
        } else {
            Err("Not a member of this event.".to_owned())
        }
    }

    pub fn lift_ban(&mut self, actor: Actor, user: &str) -> Done {
        if !self.runs_event(actor) {
            return Err(NOT_YOURS.to_owned());
        }
        self.bans.retain(|b| b.user != user);
        Ok("Ban lifted.".to_owned())
    }

    /// Sets or clears the admiral; only a server admin does this. A new admiral is added to the
    /// event if they are not in it.
    pub fn set_admiral(&mut self, actor: Actor, user: Option<&str>, now_ms: i64) -> Done {
        if !actor.admin {
            return Err("Only an admin sets the admiral.".to_owned());
        }
        let Some(user) = user else {
            self.admiral = None;
            return Ok("Admiral: role unfilled.".to_owned());
        };
        if self.member(user).is_none() {
            self.add_member(actor, user, now_ms)?;
        }
        self.admiral = Some(user.to_owned());
        Ok("Admiral set.".to_owned())
    }

    pub fn set_state(&mut self, actor: Actor, state: EventState) -> Done {
        if !self.runs_event(actor) {
            return Err(NOT_YOURS.to_owned());
        }
        self.state = state;
        Ok(match state {
            EventState::Open => "The event is open for sign-up.",
            EventState::Closed => "The event is closed. Reopen it at any time.",
            EventState::Draft => "The event is a draft.",
        }
        .to_owned())
    }

    pub fn rotate_code(&mut self, actor: Actor, now_ms: i64) -> Done {
        if !self.runs_event(actor) {
            return Err(NOT_YOURS.to_owned());
        }
        let code = self.code.rotate(now_ms).map_err(|e| e.to_string())?;
        Ok(format!(
            "Event code {code} made. Any earlier code no longer works."
        ))
    }

    pub fn revoke_code(&mut self, actor: Actor, now_ms: i64) -> Done {
        if !self.runs_event(actor) {
            return Err(NOT_YOURS.to_owned());
        }
        if self.code.revoke(now_ms) {
            Ok("Event code revoked. Members it admitted stay.".to_owned())
        } else {
            Err("There is no live event code.".to_owned())
        }
    }
}

impl EventsFile {
    pub fn get(&self, id: &str) -> Option<&Event> {
        self.events.iter().find(|e| e.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Event> {
        self.events.iter_mut().find(|e| e.id == id)
    }

    fn new_id(&self) -> Result<String, String> {
        loop {
            let id =
                format!("e-{}", token::code(2).map_err(|e| e.to_string())?).to_ascii_lowercase();
            if self.get(&id).is_none() {
                return Ok(id);
            }
        }
    }

    /// A new event from `details` with the units (and perhaps people) of `plan`, in `state`.
    pub fn create_from(
        &mut self,
        details: &EventDetails,
        plan: &Plan,
        state: EventState,
        now_ms: i64,
    ) -> Result<String, String> {
        let id = self.create(details, now_ms)?;
        let ev = self.get_mut(&id).ok_or("No such event.")?;
        ev.units.clone_from(&plan.units);
        ev.members.clone_from(&plan.members);
        for m in &mut ev.members {
            m.joined_ms = now_ms;
        }
        ev.admiral.clone_from(&plan.admiral);
        ev.next_id = plan.next_id;
        ev.join_unit.clone_from(&plan.join_unit);
        ev.state = state;
        ev.tidy();
        Ok(id)
    }

    /// A new always-on event, open at once, with a ground force and squad named
    /// [`ORG_UNIT`] that members land in when they join.
    pub fn create_always_on(
        &mut self,
        actor: Actor,
        name: &str,
        description: &str,
        listed: bool,
        now_ms: i64,
    ) -> Result<String, String> {
        let details = EventDetails {
            name: name.to_owned(),
            description: description.to_owned(),
            start_ms: now_ms,
            length_hours: DEFAULT_LENGTH_HOURS,
            listed,
        };
        let id = self.create(&details, now_ms)?;
        let ev = self.get_mut(&id).ok_or("No such event.")?;
        ev.always_on = true;
        ev.state = EventState::Open;
        let ground = ev.add_unit(actor, UnitKind::Ground, ORG_UNIT, None)?;
        ev.join_unit = Some(ev.add_unit(actor, UnitKind::Squad, ORG_UNIT, Some(&ground))?);
        Ok(id)
    }

    /// Makes the next occurrence of every repeating event that has ended: at its start plus
    /// the period, open, with the same structure, and the repeat moved onto it. Occurrences
    /// whose time passed while the relay was down are skipped but counted. Returns the new ids.
    pub fn repeat_due(&mut self, now_ms: i64) -> Result<Vec<String>, String> {
        let due: Vec<String> = self
            .events
            .iter()
            .filter(|e| e.repeat.is_some() && e.ended(now_ms))
            .map(|e| e.id.clone())
            .collect();
        let mut made = Vec::new();
        for id in due {
            let Some(ev) = self.get_mut(&id) else {
                continue;
            };
            let Some(repeat) = ev.repeat.take() else {
                continue;
            };
            let ev = ev.clone();
            let period = i64::from(repeat.every_days) * DAY_MS;
            let length = i64::from(ev.length_hours) * HOUR_MS;
            let mut start = ev.start_ms + period;
            let mut nth = repeat.nth + 1;
            while start + length <= now_ms {
                start += period;
                nth += 1;
            }
            if repeat.times.is_some_and(|t| nth > t) {
                continue;
            }
            let mut plan = ev.plan(repeat.keep_members);
            for m in &mut plan.members {
                m.via = JoinVia::Added {
                    by: repeat.by.clone(),
                };
            }
            let details = EventDetails {
                name: ev.name.clone(),
                description: ev.description.clone(),
                start_ms: start,
                length_hours: ev.length_hours,
                listed: ev.listed,
            };
            let next = self.create_from(&details, &plan, EventState::Open, now_ms)?;
            if let Some(n) = self.get_mut(&next) {
                n.repeat = Some(Repeat { nth, ..repeat });
            }
            made.push(next);
        }
        Ok(made)
    }

    /// Whether any repeating event has ended, so [`EventsFile::repeat_due`] has work.
    pub fn repeat_pending(&self, now_ms: i64) -> bool {
        self.events
            .iter()
            .any(|e| e.repeat.is_some() && e.ended(now_ms))
    }

    pub fn create(&mut self, details: &EventDetails, now_ms: i64) -> Result<String, String> {
        let problems = details.problems();
        if !problems.is_empty() {
            return Err(problems.join(" "));
        }
        let id = self.new_id()?;
        self.events.push(Event {
            id: id.clone(),
            name: details.name.trim().to_owned(),
            description: details.description.trim().to_owned(),
            start_ms: details.start_ms,
            length_hours: details.length_hours,
            old_end_ms: None,
            state: EventState::Draft,
            listed: details.listed,
            admiral: None,
            units: Vec::new(),
            members: Vec::new(),
            bans: Vec::new(),
            code: Codes::default(),
            created_ms: now_ms,
            next_id: 0,
            always_on: false,
            join_unit: None,
            repeat: None,
        });
        Ok(id)
    }

    pub fn delete(&mut self, id: &str) -> bool {
        let before = self.events.len();
        self.events.retain(|e| e.id != id);
        self.events.len() != before
    }

    /// The event whose live code `typed` is, and the code's generation.
    pub fn by_code(&self, typed: &str) -> Option<(String, u32)> {
        self.events
            .iter()
            .find_map(|e| e.code.check(typed).map(|g| (e.id.clone(), g)))
    }

    /// Takes a deleted account out of every event.
    pub fn drop_user(&mut self, user: &str) {
        for e in &mut self.events {
            e.drop_member(user);
            e.bans.retain(|b| b.user != user);
        }
    }

    /// Deletes every event that ended `keep_ms` or more ago; returns their ids. Always-on
    /// events never end.
    pub fn clear_ended(&mut self, now_ms: i64, keep_ms: i64) -> Vec<String> {
        let expired = |e: &Event| !e.always_on && now_ms - e.end_ms() >= keep_ms;
        let gone: Vec<String> = self
            .events
            .iter()
            .filter(|e| expired(e))
            .map(|e| e.id.clone())
            .collect();
        self.events.retain(|e| !expired(e));
        gone
    }

    /// Gives every event saved with an end instead of a length its length; returns whether
    /// any changed. The old end stays in the file.
    pub fn migrate(&mut self) -> bool {
        let mut changed = false;
        for e in &mut self.events {
            if !LENGTH_HOURS.contains(&e.length_hours) {
                e.length_hours = length_from_end(e.start_ms, e.old_end_ms);
                changed = true;
            }
        }
        changed
    }
}

/// Reads `events.json`. One from before accounts (keyed by fleet keys, with no account to map
/// them to) is kept as `events.json.migrated`, and the store starts empty.
pub fn load(store: &Store) -> io::Result<EventsFile> {
    let Some(raw) = store.read::<serde_json::Value>(EVENTS_FILE)? else {
        return Ok(EventsFile::default());
    };
    if raw.get("schemaVersion").and_then(serde_json::Value::as_u64)
        == Some(u64::from(SCHEMA_VERSION))
    {
        let mut file: EventsFile = serde_json::from_value(raw)?;
        if file.migrate() {
            store.write(EVENTS_FILE, &file)?;
            tracing::info!("gave events saved with an end a length in hours");
        }
        return Ok(file);
    }
    store.archive(EVENTS_FILE)?;
    tracing::info!("archived the pre-account {EVENTS_FILE} as {EVENTS_FILE}.migrated");
    let empty = EventsFile::default();
    store.write(EVENTS_FILE, &empty)?;
    Ok(empty)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADMIN: Actor = Actor {
        user: "admin",
        admin: true,
    };

    fn as_user(user: &str) -> Actor<'_> {
        Actor { user, admin: false }
    }

    fn details() -> EventDetails {
        EventDetails {
            name: "Op One".to_owned(),
            description: String::new(),
            start_ms: 0,
            length_hours: DEFAULT_LENGTH_HOURS,
            listed: true,
        }
    }

    fn open_event() -> Event {
        let mut f = EventsFile::default();
        let id = f.create(&details(), 0).unwrap();
        let mut ev = f.events.remove(0);
        assert_eq!(ev.id, id);
        ev.set_state(ADMIN, EventState::Open).unwrap();
        ev
    }

    fn join(ev: &mut Event, users: &[&str]) {
        for u in users {
            ev.sign_up(u, None, JoinVia::List, u, 0).unwrap();
        }
    }

    /// The approved structure: a fleet with a multi-crew ship, a wing with a squadron, a ground
    /// force with a squad.
    struct Op {
        ev: Event,
        fleet: String,
        ship: String,
        wing: String,
        squadron: String,
        ground: String,
        squad: String,
    }

    fn op() -> Op {
        let mut ev = open_event();
        join(
            &mut ev,
            &[
                "adm", "fc", "cap", "pil", "crew", "wc", "sc", "p1", "p2", "gc", "sqc", "sol",
                "loose",
            ],
        );
        ev.set_admiral(ADMIN, Some("adm"), 0).unwrap();
        let a = as_user("adm");
        let fleet = ev
            .add_unit(a, UnitKind::Fleet, "First Fleet", None)
            .unwrap();
        let wing = ev.add_unit(a, UnitKind::Wing, "Air Wing", None).unwrap();
        let ground = ev.add_unit(a, UnitKind::Ground, "Ground", None).unwrap();
        ev.set_lead(a, &fleet, Some("fc"), "fc").unwrap();
        ev.set_lead(a, &wing, Some("wc"), "wc").unwrap();
        ev.set_lead(a, &ground, Some("gc"), "gc").unwrap();
        let fc = as_user("fc");
        let ship = ev
            .add_unit(fc, UnitKind::Ship, "Polaris", Some(&fleet))
            .unwrap();
        ev.set_lead(fc, &ship, Some("cap"), "cap").unwrap();
        ev.seat(fc, "pil", &ship, Seat::Pilot, "pil").unwrap();
        ev.seat(fc, "crew", &ship, Seat::Crew, "crew").unwrap();
        let wc = as_user("wc");
        let squadron = ev
            .add_unit(wc, UnitKind::Squadron, "Red", Some(&wing))
            .unwrap();
        ev.set_lead(wc, &squadron, Some("sc"), "sc").unwrap();
        ev.seat(as_user("sc"), "p1", &squadron, Seat::Pilot, "p1")
            .unwrap();
        ev.choose("p2", &squadron, "p2").unwrap();
        let gc = as_user("gc");
        let squad = ev
            .add_unit(gc, UnitKind::Squad, "Alpha", Some(&ground))
            .unwrap();
        ev.set_lead(gc, &squad, Some("sqc"), "sqc").unwrap();
        ev.choose("sol", &squad, "sol").unwrap();
        Op {
            ev,
            fleet,
            ship,
            wing,
            squadron,
            ground,
            squad,
        }
    }

    fn ship_of(ev: &Event, user: &str) -> String {
        ev.member(user).unwrap().unit.clone().unwrap()
    }

    #[test]
    fn event_details_are_checked() {
        let mut d = details();
        assert!(d.problems().is_empty());
        d.name = "<b>".to_owned();
        d.length_hours = 0;
        d.description = "x".repeat(MAX_DESCRIPTION + 1);
        assert_eq!(d.problems().len(), 3);
        assert!(EventsFile::default().create(&d, 0).is_err());
    }

    #[test]
    fn an_event_runs_its_length_from_the_start() {
        let ev = open_event();
        assert_eq!(ev.length_hours, 3);
        assert_eq!(ev.end_ms(), 3 * HOUR_MS);

        for (text, hours) in [("1", Some(1)), ("3", Some(3)), (" 24 ", Some(24))] {
            assert_eq!(parse_length(text).ok(), hours);
        }
        for text in ["0", "25", "-1", "", "4.5", "three"] {
            assert_eq!(
                parse_length(text),
                Err("The length must be 1 to 24 hours.".to_owned()),
                "{text:?}"
            );
        }
        let mut d = details();
        for hours in [0, 25] {
            d.length_hours = hours;
            assert_eq!(d.problems(), ["The length must be 1 to 24 hours."]);
        }
        for hours in [1, 24] {
            d.length_hours = hours;
            assert!(d.problems().is_empty());
        }
    }

    #[test]
    fn events_saved_with_an_end_get_a_length() {
        // 13:00 to 16:00.
        let start = 13 * HOUR_MS;
        assert_eq!(length_from_end(start, Some(16 * HOUR_MS)), 3);
        assert_eq!(length_from_end(start, Some(16 * HOUR_MS + 1)), 4);
        assert_eq!(length_from_end(start, Some(start + 10 * 60_000)), 1);
        assert_eq!(length_from_end(start, Some(start)), 1);
        assert_eq!(length_from_end(start, Some(start - HOUR_MS)), 1);
        assert_eq!(length_from_end(start, Some(start + 24 * HOUR_MS)), 24);
        assert_eq!(length_from_end(start, Some(start + 30 * HOUR_MS)), 24);
        assert_eq!(length_from_end(start, Some(i64::MAX)), 24);
        assert_eq!(length_from_end(start, None), 3);

        let ev = |end: Option<i64>| {
            let mut v = serde_json::to_value(open_event()).unwrap();
            let o = v.as_object_mut().unwrap();
            o.remove("lengthHours");
            o.insert("startMs".to_owned(), start.into());
            o.insert("connectHours".to_owned(), 6.into());
            if let Some(end) = end {
                o.insert("endMs".to_owned(), end.into());
            }
            v
        };
        let raw = serde_json::json!({
            "schemaVersion": SCHEMA_VERSION,
            "events": [ev(Some(16 * HOUR_MS)), ev(None)],
        });
        let mut f: EventsFile = serde_json::from_value(raw.clone()).unwrap();
        assert!(f.migrate());
        assert_eq!(f.events[0].length_hours, 3);
        assert_eq!(f.events[0].end_ms(), 16 * HOUR_MS);
        assert_eq!(f.events[1].length_hours, 3);
        assert!(!f.migrate());
        // The old end stays in the file; connectHours is gone.
        let saved = serde_json::to_value(&f).unwrap();
        assert_eq!(saved["events"][0]["endMs"], 16 * HOUR_MS);
        assert_eq!(saved["events"][0]["lengthHours"], 3);
        assert!(saved["events"][1].get("endMs").is_none());
        assert!(saved["events"][0].get("connectHours").is_none());

        // On load, and saved so.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        std::fs::write(dir.path().join(EVENTS_FILE), raw.to_string()).unwrap();
        assert_eq!(load(&store).unwrap(), f);
        let on_disk: serde_json::Value = store.read(EVENTS_FILE).unwrap().unwrap();
        assert_eq!(on_disk, saved);
    }

    #[test]
    fn a_batch_seats_everyone_or_nobody() {
        fn numbered(mut rows: Vec<SeatRow>) -> Vec<SeatRow> {
            for (i, r) in rows.iter_mut().enumerate() {
                r.row = i + 1;
            }
            rows
        }
        fn row<'a>(user: &'a str, unit: &'a str, seat: Seat) -> SeatRow<'a> {
            SeatRow {
                row: 0,
                user,
                unit,
                seat,
                handle: user,
            }
        }
        let mut o = op();
        let fc = as_user("fc");
        let idris =
            o.ev.add_unit(fc, UnitKind::Ship, "Idris", Some(&o.fleet))
                .unwrap();
        let place = |ev: &Event, u: &str| {
            let m = ev.member(u).unwrap();
            (m.unit.clone(), m.seat)
        };

        // Success: several members, each with their seat, in one go.
        let done =
            o.ev.seat_many(
                fc,
                &numbered(vec![
                    row("loose", &idris, Seat::Pilot),
                    row("crew", &idris, Seat::Copilot),
                    row("pil", &idris, Seat::Crew),
                ]),
            )
            .unwrap();
        assert_eq!(
            done,
            "Seated 3: loose as Pilot, crew as Copilot, pil as Crew."
        );
        assert_eq!(
            place(&o.ev, "loose"),
            (Some(idris.clone()), Some(Seat::Pilot))
        );
        assert_eq!(
            place(&o.ev, "crew"),
            (Some(idris.clone()), Some(Seat::Copilot))
        );
        assert_eq!(place(&o.ev, "pil"), (Some(idris.clone()), Some(Seat::Crew)));

        // One bad row (outside the actor's units): nobody moves, and the row is named.
        let before = o.ev.clone();
        let err =
            o.ev.seat_many(
                fc,
                &numbered(vec![
                    row("pil", &o.ship, Seat::Crew),
                    row("sol", &o.ship, Seat::Crew),
                ]),
            )
            .unwrap_err();
        assert_eq!(
            err,
            "Row 2 (sol): That is outside the units you command. Nobody was moved."
        );
        assert_eq!(o.ev, before);
        // A bad seat for the unit kind.
        let err =
            o.ev.seat_many(
                as_user("adm"),
                &numbered(vec![
                    row("pil", &o.squad, Seat::Soldier),
                    row("loose", &o.squad, Seat::Crew),
                ]),
            )
            .unwrap_err();
        assert!(
            err.starts_with("Row 2 (loose): A squad takes soldiers."),
            "{err}"
        );
        assert_eq!(o.ev, before);

        // Duplicates: a member twice, or a ship's pilot or copilot seat twice.
        let err =
            o.ev.seat_many(
                fc,
                &numbered(vec![
                    row("pil", &o.ship, Seat::Crew),
                    row("pil", &idris, Seat::Crew),
                ]),
            )
            .unwrap_err();
        assert_eq!(
            err,
            "Row 2 (pil): they are in another row too. Nobody was moved."
        );
        for seat in [Seat::Pilot, Seat::Copilot] {
            let err =
                o.ev.seat_many(
                    fc,
                    &numbered(vec![row("pil", &o.ship, seat), row("loose", &o.ship, seat)]),
                )
                .unwrap_err();
            assert!(
                err.starts_with("Row 2 (loose): another row takes the same"),
                "{err}"
            );
        }
        // Crew, squadron pilots and soldiers take many.
        assert!(
            o.ev.seat_many(
                as_user("adm"),
                &numbered(vec![
                    row("pil", &o.squadron, Seat::Pilot),
                    row("loose", &o.squadron, Seat::Pilot),
                    row("crew", &o.squad, Seat::Soldier),
                ]),
            )
            .is_ok()
        );
        assert_eq!(o.ev.children(Some(&o.squadron)).count(), 5);
        assert!(o.ev.seat_many(ADMIN, &[]).is_err());
    }

    #[test]
    fn roles_follow_the_tree() {
        let o = op();
        let ev = &o.ev;
        let top = |u: &str| ev.top_role(u);
        assert_eq!(top("adm"), Some(Role::Admiral));
        assert_eq!(top("fc"), Some(Role::FleetCommander));
        assert_eq!(top("wc"), Some(Role::WingCommander));
        assert_eq!(top("gc"), Some(Role::GroundCommander));
        assert_eq!(top("sc"), Some(Role::SquadronCommander));
        assert_eq!(top("sqc"), Some(Role::SquadCommander));
        assert_eq!(top("cap"), Some(Role::Captain));
        assert_eq!(top("pil"), Some(Role::Pilot));
        assert_eq!(top("crew"), Some(Role::Crew));
        assert_eq!(top("p1"), Some(Role::Pilot));
        assert_eq!(top("sol"), Some(Role::Soldier));
        assert_eq!(top("loose"), None);
        assert_eq!(ev.roles_of("cap"), [Role::Captain, Role::Crew]);
        assert_eq!(ev.roles_of("sc"), [Role::SquadronCommander, Role::Pilot]);
        assert_eq!(ev.roles_of("sqc"), [Role::SquadCommander, Role::Soldier]);
        // Squadron ships are made per pilot and named after them.
        let ships: Vec<&str> = ev
            .children(Some(&o.squadron))
            .map(|u| u.name.as_str())
            .collect();
        assert_eq!(ships, ["sc", "p1", "p2"]);
        assert!(ev.children(Some(&o.squadron)).all(|s| s.lead.is_some()));
        // Unassigned: members in no unit who lead nothing.
        let loose: Vec<&str> = ev.unassigned().map(|m| m.user.as_str()).collect();
        assert_eq!(loose, ["loose"]);
        assert_eq!(Role::ALL.len(), 11);
        assert_eq!(Role::FleetCommander.label(), "Fleet Commander");
        assert_eq!(Role::SquadronCommander.id(), "squadron_commander");
    }

    #[test]
    fn the_role_visibility_matrix() {
        let o = op();
        let ev = &o.ev;
        let everyone = [
            "adm", "fc", "cap", "pil", "crew", "wc", "sc", "p1", "p2", "gc", "sqc", "sol", "loose",
        ];
        let sees = |viewer: &str| -> Vec<&str> {
            everyone
                .iter()
                .copied()
                .filter(|s| ev.may_see(viewer, s))
                .collect()
        };
        assert_eq!(
            sees("adm").len(),
            everyone.len() - 2,
            "admiral: everyone placed"
        );
        assert_eq!(
            sees("fc"),
            ["cap", "pil", "crew"],
            "fleet: its ships' crews"
        );
        assert_eq!(sees("cap"), ["pil", "crew"], "captain: own ship");
        assert_eq!(sees("crew"), ["cap", "pil"], "crew: own ship");
        assert_eq!(sees("wc"), ["sc", "p1", "p2"], "wing: its squadrons");
        assert_eq!(sees("p1"), ["sc", "p2"], "pilots see their whole squadron");
        assert_eq!(sees("gc"), ["sqc", "sol"]);
        assert_eq!(sees("sol"), ["sqc"]);
        assert!(sees("loose").is_empty(), "Unassigned: nobody");
        assert!(
            everyone.iter().all(|v| !ev.may_see(v, "loose")),
            "nobody, not the admiral nor a commander, sees an Unassigned member's card"
        );
        assert!(!ev.may_see("stranger", "crew"));
        assert!(!ev.may_see("crew", "stranger"));
    }

    #[test]
    fn powers_split_between_admin_admiral_and_commanders() {
        let mut o = op();
        let ev = &mut o.ev;
        assert_eq!(ev.power(ADMIN), Power::Admin);
        assert_eq!(ev.power(as_user("adm")), Power::Admiral);
        assert_eq!(ev.power(as_user("sqc")), Power::Commander);
        assert_eq!(ev.power(as_user("cap")), Power::Member);
        assert_eq!(ev.power(as_user("stranger")), Power::None);

        // Only an admin sets the admiral, and the admiral cannot hand it off or leave.
        assert!(ev.set_admiral(as_user("adm"), Some("fc"), 0).is_err());
        assert!(ev.remove(as_user("adm"), "adm", false, 0).is_err());
        // Commanders work within their own unit, never above it or beside it.
        let fc = as_user("fc");
        assert!(ev.add_unit(fc, UnitKind::Fleet, "Mine", None).is_err());
        assert!(ev.set_lead(fc, &o.fleet, Some("crew"), "crew").is_err());
        assert!(ev.seat(fc, "sol", &o.ship, Seat::Crew, "sol").is_err());
        assert!(ev.seat(fc, "loose", &o.ship, Seat::Crew, "loose").is_ok());
        assert!(
            ev.add_unit(fc, UnitKind::Squad, "X", Some(&o.ground))
                .is_err()
        );
        // A captain is not a commander.
        assert!(
            ev.seat(as_user("cap"), "crew", &o.ship, Seat::Copilot, "crew")
                .is_err()
        );
        // Only the admin or admiral adds, removes and kicks.
        assert!(ev.remove(fc, "crew", true, 0).is_err());
        assert!(ev.add_member(fc, "newcomer", 0).is_err());
        assert!(ev.remove(as_user("adm"), "crew", true, 5).is_ok());
        assert!(ev.is_banned("crew"));
        assert!(ev.sign_up("crew", None, JoinVia::List, "crew", 6).is_err());
        ev.lift_ban(as_user("adm"), "crew").unwrap();
        assert!(ev.sign_up("crew", None, JoinVia::List, "crew", 7).is_ok());
    }

    #[test]
    fn vacated_roles_are_unfilled_and_seats_stay_unique() {
        let mut o = op();
        let ev = &mut o.ev;
        let a = as_user("adm");
        // A second pilot on the ship: the first becomes crew.
        ev.seat(a, "crew", &o.ship, Seat::Pilot, "crew").unwrap();
        assert_eq!(ev.member("pil").unwrap().seat, Some(Seat::Crew));
        // The captain moved off the ship: the role is unfilled.
        ev.seat(a, "cap", &o.squad, Seat::Soldier, "cap").unwrap();
        assert_eq!(ev.unit(&o.ship).unwrap().lead, None);
        // The squadron commander leaving their ship: the ship goes, and the role is unfilled.
        let ships = ev.children(Some(&o.squadron)).count();
        ev.unseat(a, "sc").unwrap();
        assert_eq!(ev.children(Some(&o.squadron)).count(), ships - 1);
        assert_eq!(ev.unit(&o.squadron).unwrap().lead, None);
        // A copilot on a pilot's ship goes Unassigned with the pilot.
        let p1_ship = ship_of(ev, "p1");
        ev.seat(a, "loose", &p1_ship, Seat::Copilot, "loose")
            .unwrap();
        assert!(ev.seat(a, "crew", &p1_ship, Seat::Crew, "crew").is_err());
        ev.remove(a, "p1", false, 0).unwrap();
        assert!(ev.unit(&p1_ship).is_none());
        assert_eq!(ev.member("loose").unwrap().unit, None);
        // Removing a unit sends its members to Unassigned and unfills its leads.
        ev.remove_unit(a, &o.wing).unwrap();
        assert!(ev.unit(&o.squadron).is_none());
        assert_eq!(ev.member("p2").unwrap().unit, None);
        assert_eq!(ev.top_role("wc"), None);
        // A deleted account drops out with every role.
        let mut f = EventsFile {
            events: vec![ev.clone()],
            ..EventsFile::default()
        };
        f.drop_user("fc");
        assert_eq!(f.events[0].unit(&o.fleet).unwrap().lead, None);
        f.drop_user("adm");
        assert_eq!(f.events[0].admiral, None);
    }

    #[test]
    fn sign_up_rules() {
        let mut ev = open_event();
        // No units yet: Unassigned; choosing comes later.
        ev.sign_up("a", None, JoinVia::List, "a", 0).unwrap();
        assert!(ev.choose("a", "u99", "a").is_err());
        let ground = ev.add_unit(ADMIN, UnitKind::Ground, "G", None).unwrap();
        assert!(ev.choose("a", &ground, "a").is_err(), "not a squad");
        let squad = ev
            .add_unit(ADMIN, UnitKind::Squad, "S", Some(&ground))
            .unwrap();
        ev.choose("a", &squad, "a").unwrap();
        assert_eq!(ev.member("a").unwrap().seat, Some(Seat::Soldier));
        assert!(
            ev.choose("a", &squad, "a").is_err(),
            "only while Unassigned"
        );
        assert!(ev.sign_up("a", None, JoinVia::List, "a", 0).is_err());
        // Unlisted: by code only. Draft or closed: not at all.
        ev.listed = false;
        assert!(ev.sign_up("b", None, JoinVia::List, "b", 0).is_err());
        assert!(
            ev.sign_up("b", Some(&squad), JoinVia::Code { generation: 1 }, "b", 0)
                .is_ok()
        );
        ev.state = EventState::Closed;
        assert!(
            ev.sign_up("c", None, JoinVia::Code { generation: 1 }, "c", 0)
                .is_err()
        );
        assert_eq!(ev.choosable().count(), 1);
    }

    #[test]
    fn event_codes_find_their_event() {
        let mut f = EventsFile::default();
        let id = f.create(&details(), 0).unwrap();
        let ev = f.get_mut(&id).unwrap();
        assert!(ev.rotate_code(as_user("x"), 0).is_err());
        ev.rotate_code(ADMIN, 0).unwrap();
        let code = ev.code.current().unwrap().code.clone();
        assert_eq!(f.by_code(&code), Some((id.clone(), 1)));
        f.get_mut(&id).unwrap().revoke_code(ADMIN, 1).unwrap();
        assert_eq!(f.by_code(&code), None);
    }

    #[test]
    fn events_clear_seven_days_after_they_end() {
        let mut f = EventsFile::default();
        let id = f.create(&details(), 0).unwrap();
        let end = 3 * HOUR_MS;
        assert!(
            f.clear_ended(end + KEEP_AFTER_END_MS - 1, KEEP_AFTER_END_MS)
                .is_empty()
        );
        assert_eq!(
            f.clear_ended(end + KEEP_AFTER_END_MS, KEEP_AFTER_END_MS),
            [id]
        );
        assert!(f.events.is_empty());
    }

    #[test]
    fn always_on_events_are_never_cleared_and_take_joiners_into_org() {
        let mut f = EventsFile::default();
        let id = f.create_always_on(ADMIN, "Hangout", "", true, 0).unwrap();
        let scheduled = f.create(&details(), 0).unwrap();
        let ev = f.get_mut(&id).unwrap();
        assert_eq!(ev.state, EventState::Open);
        let squad = ev.join_unit.clone().unwrap();
        assert_eq!(ev.unit(&squad).unwrap().kind, UnitKind::Squad);
        assert_eq!(ev.unit(&squad).unwrap().name, ORG_UNIT);
        ev.sign_up("a", None, JoinVia::List, "a", 5).unwrap();
        assert_eq!(
            ev.member("a").unwrap().unit.as_deref(),
            Some(squad.as_str())
        );
        assert_eq!(ev.member("a").unwrap().seat, Some(Seat::Soldier));
        assert!(ev.drop_member("a"));
        assert!(!ev.ended(i64::MAX / 2));
        assert_eq!(ev.reported_end_ms(1000), 1000 + ALWAYS_ON_AHEAD_MS);
        assert!(
            ev.set_repeat(
                ADMIN,
                Some(Repeat {
                    every_days: 7,
                    times: None,
                    nth: 1,
                    keep_members: false,
                    by: "admin".to_owned(),
                })
            )
            .is_err()
        );
        let far = 1000 * DAY_MS;
        assert_eq!(f.clear_ended(far, KEEP_AFTER_END_MS), [scheduled]);
        assert!(f.get(&id).is_some());
    }

    #[test]
    fn an_events_file_from_before_these_features_loads() {
        let mut v = serde_json::to_value(open_event()).unwrap();
        let o = v.as_object_mut().unwrap();
        for k in ["alwaysOn", "joinUnit", "repeat"] {
            assert!(o.remove(k).is_none(), "{k} is not written when unset");
        }
        let raw = serde_json::json!({ "schemaVersion": SCHEMA_VERSION, "events": [v] });
        let f: EventsFile = serde_json::from_value(raw).unwrap();
        let ev = &f.events[0];
        assert!(!ev.always_on && ev.join_unit.is_none() && ev.repeat.is_none());
    }

    fn weekly(times: Option<u32>, keep_members: bool) -> Repeat {
        Repeat {
            every_days: 7,
            times,
            nth: 1,
            keep_members,
            by: "admin".to_owned(),
        }
    }

    #[test]
    fn a_repeat_makes_the_next_occurrence_when_this_one_ends() {
        let mut o = op();
        o.ev.rotate_code(ADMIN, 0).unwrap();
        o.ev.remove(ADMIN, "loose", true, 0).unwrap();
        assert!(
            o.ev.set_repeat(as_user("adm"), Some(weekly(None, false)))
                .is_err()
        );
        o.ev.set_repeat(ADMIN, Some(weekly(None, false))).unwrap();
        let first = o.ev.id.clone();
        let mut f = EventsFile {
            events: vec![o.ev],
            ..EventsFile::default()
        };
        let end = 3 * HOUR_MS;
        assert!(!f.repeat_pending(end - 1));
        assert!(f.repeat_due(end - 1).unwrap().is_empty());
        let made = f.repeat_due(end).unwrap();
        assert_eq!(made.len(), 1);
        // Only one future occurrence: nothing more until the next one ends.
        assert!(f.repeat_due(end + HOUR_MS).unwrap().is_empty());
        assert_eq!(f.get(&first).unwrap().repeat, None);
        let next = f.get(&made[0]).unwrap();
        assert_eq!(next.start_ms, 7 * DAY_MS);
        assert_eq!(next.state, EventState::Open);
        assert_eq!(next.repeat.as_ref().unwrap().nth, 2);
        // The units without people: a squadron's ships go with their pilots.
        assert_eq!(next.units.len(), 6);
        assert!(next.units.iter().all(|u| u.lead.is_none()));
        assert!(next.members.is_empty() && next.admiral.is_none());
        assert!(next.code.generations.is_empty() && next.bans.is_empty());
        assert_eq!((next.name.as_str(), next.length_hours), ("Op One", 3));

        // The first occurrence is cleared as usual; the series goes on.
        assert_eq!(
            f.clear_ended(end + KEEP_AFTER_END_MS, KEEP_AFTER_END_MS),
            [first]
        );
        let second = made[0].clone();
        let made = f.repeat_due(7 * DAY_MS + end).unwrap();
        assert_eq!(f.get(&made[0]).unwrap().start_ms, 14 * DAY_MS);
        assert_eq!(f.get(&second).unwrap().repeat, None);
    }

    #[test]
    fn a_repeat_keeps_members_only_when_asked_and_stops_after_its_times() {
        let mut o = op();
        o.ev.set_repeat(ADMIN, Some(weekly(Some(2), true))).unwrap();
        let mut f = EventsFile {
            events: vec![o.ev.clone()],
            ..EventsFile::default()
        };
        let made = f.repeat_due(3 * HOUR_MS).unwrap();
        let next = f.get(&made[0]).unwrap();
        assert_eq!(next.members.len(), o.ev.members.len());
        assert_eq!(next.admiral.as_deref(), Some("adm"));
        assert_eq!(next.top_role("sc"), Some(Role::SquadronCommander));
        assert_eq!(next.units.len(), o.ev.units.len());
        assert!(next.members.iter().all(|m| m.via
            == JoinVia::Added {
                by: "admin".to_owned()
            }));
        assert_eq!(
            next.repeat.as_ref().unwrap().text(),
            "every week, occurrence 2 of 2"
        );
        // The second of two is the last.
        assert!(f.repeat_due(7 * DAY_MS + 3 * HOUR_MS).unwrap().is_empty());
        assert!(f.events.iter().all(|e| e.repeat.is_none()));
    }

    #[test]
    fn missed_occurrences_are_skipped_and_counted() {
        let mut ev = open_event();
        ev.set_repeat(
            ADMIN,
            Some(Repeat {
                every_days: 1,
                times: Some(10),
                ..weekly(None, false)
            }),
        )
        .unwrap();
        let mut f = EventsFile {
            events: vec![ev],
            ..EventsFile::default()
        };
        // Down for three and a half days: the next is the one still to come.
        let made = f.repeat_due(3 * DAY_MS + 12 * HOUR_MS).unwrap();
        let next = f.get(&made[0]).unwrap();
        assert_eq!(next.start_ms, 4 * DAY_MS);
        assert_eq!(next.repeat.as_ref().unwrap().nth, 5);
        // Past the last of ten: no more.
        let mut f2 = f.clone();
        assert!(f2.repeat_due(30 * DAY_MS).unwrap().is_empty());
    }

    #[test]
    fn repeat_settings_are_checked_and_can_be_stopped() {
        let mut ev = open_event();
        for bad in [0, 91] {
            let r = Repeat {
                every_days: bad,
                ..weekly(None, false)
            };
            assert!(ev.set_repeat(ADMIN, Some(r)).is_err());
        }
        for bad in [1, 101] {
            assert!(
                ev.set_repeat(ADMIN, Some(weekly(Some(bad), false)))
                    .is_err()
            );
        }
        ev.set_repeat(ADMIN, Some(weekly(Some(3), false))).unwrap();
        ev.repeat.as_mut().unwrap().nth = 3;
        assert!(ev.set_repeat(ADMIN, Some(weekly(Some(2), false))).is_err());
        ev.set_repeat(ADMIN, Some(weekly(None, false))).unwrap();
        assert_eq!(ev.repeat.as_ref().unwrap().nth, 3, "kept when changed");
        ev.set_repeat(ADMIN, None).unwrap();
        assert!(ev.repeat.is_none());
        let mut f = EventsFile {
            events: vec![ev],
            ..EventsFile::default()
        };
        assert!(f.repeat_due(100 * DAY_MS).unwrap().is_empty());
    }

    #[test]
    fn a_pre_account_events_file_is_archived_and_the_store_starts_empty() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let old = r#"{"schemaVersion":1,"events":[{"structure":{"event":{"id":"e-ab12","name":"Test","state":"open"}}}]}"#;
        std::fs::write(dir.path().join(EVENTS_FILE), old).unwrap();
        let file = load(&store).unwrap();
        assert!(file.events.is_empty());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("events.json.migrated")).unwrap(),
            old
        );
        let mut f = file;
        f.create(&details(), 0).unwrap();
        store.write(EVENTS_FILE, &f).unwrap();
        assert_eq!(load(&store).unwrap(), f);
    }

    #[test]
    fn the_store_holds_user_ids_never_keys() {
        let o = op();
        let text = serde_json::to_string(&o.ev).unwrap();
        assert!(text.contains(r#""admiral":"adm""#));
        assert!(!text.contains("key"));
    }
}
