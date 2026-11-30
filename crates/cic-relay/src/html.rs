//! The portal's pages, as HTML strings. Everything is served by the relay (styles, script,
//! emblem and icons), so a page loads nothing from elsewhere. Every value from data or input is
//! escaped with [`esc`]. Pages show structure and people only; cards reach an event's Live page
//! by its stream alone and are drawn in the browser, so no page carries card data in its HTML.

use std::collections::HashSet;
use std::fmt::Write;

use jiff::tz::TimeZone;

use crate::admin::build_id;
use crate::auth::{Flash, MIN_PASSWORD};
use crate::codes::{Codes, EndHow};
use crate::events::{
    Actor, DEFAULT_LENGTH_HOURS, Event, EventState, EventsFile, JoinVia, LENGTH_HOURS, Power,
    REPEAT_DAYS, REPEAT_TIMES, Role, Unit, UnitKind,
};
use crate::templates::TemplatesFile;
use crate::tz::{self, ClockStyle, TimePrefs};
use crate::users::{AccountFilter, User, UsersFile, Via, ViaKind};

pub fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// The icon for a role, drawn inline so it needs no request. Always shown next to its label.
pub fn role_icon(role: Role) -> String {
    let path = match role {
        Role::Admiral => "M12 2l2.9 6.6 7.1.6-5.4 4.7 1.6 7-6.2-3.7-6.2 3.7 1.6-7L2 9.2l7.1-.6z",
        Role::FleetCommander => {
            "M4 6l8-4 8 4v3l-8-4-8 4zM4 12l8-4 8 4v3l-8-4-8 4zM4 18l8-4 8 4v3l-8-4-8 4z"
        }
        Role::WingCommander => "M4 11l8-6 8 6v3l-8-6-8 6zM4 18l8-6 8 6v3l-8-6-8 6z",
        Role::GroundCommander => "M12 2l8 3v6c0 5-3.4 9.4-8 11-4.6-1.6-8-6-8-11V5z",
        Role::SquadronCommander => "M2 14l10-7 10 7v3l-10-7-10 7zM9 19h6v2H9z",
        Role::SquadCommander => "M4 15l8-6 8 6v4l-8-6-8 6z",
        Role::Captain => {
            "M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20zm0 4a6 6 0 1 1 0 12 6 6 0 0 1 0-12zm-1 2v3H8v2h3v3h2v-3h3v-2h-3V8z"
        }
        Role::Pilot => "M12 2l9 19-9-5-9 5z",
        Role::Copilot => "M12 2l9 19-9-5-9 5zm0 5l-5 10 5-3 5 3z",
        Role::Crew => "M12 3a4 4 0 1 1 0 8 4 4 0 0 1 0-8zm-8 18c0-4.4 3.6-7 8-7s8 2.6 8 7z",
        Role::Soldier => "M12 2l10 10-10 10L2 12z",
    };
    let label = role.label();
    format!(
        r#"<svg class="ri ri-{}" viewBox="0 0 24 24" aria-label="{label}" role="img"><title>{label}</title><path d="{path}"/></svg>"#,
        role.id()
    )
}

fn state_badge(state: EventState) -> &'static str {
    match state {
        EventState::Draft => r#"<span class="badge draft">Draft</span>"#,
        EventState::Open => r#"<span class="badge open">Open</span>"#,
        EventState::Closed => r#"<span class="badge closed">Closed</span>"#,
    }
}

fn listed_badge(listed: bool) -> &'static str {
    if listed {
        r#"<span class="badge listed">Published</span>"#
    } else {
        r#"<span class="badge unlisted">Unlisted</span>"#
    }
}

/// How the viewer sees times: a fixed zone (`None` for the browser's) and a clock.
#[derive(Debug, Clone, Default)]
pub struct Times {
    pub zone: Option<TimeZone>,
    pub clock: ClockStyle,
}

impl Times {
    pub fn of(prefs: &TimePrefs) -> Self {
        Self {
            zone: prefs.zone(),
            clock: prefs.clock,
        }
    }

    /// A time for people: the UTC instant for the script, and a fallback in the viewer's fixed
    /// zone, or in UTC when the zone is the browser's.
    pub fn when(&self, ms: i64) -> String {
        format!(
            r#"<time datetime="{}">{}</time>"#,
            tz::iso_utc(ms),
            tz::format(ms, self.zone.as_ref().unwrap_or(&TimeZone::UTC), self.clock)
        )
    }

    /// "ends about 16:00": when an event that starts at `start_ms` ends, as a clock time in the
    /// viewer's zone (the script rewrites it with the browser's).
    pub fn ends(&self, start_ms: i64, end_ms: i64) -> String {
        format!(
            r#"ends about <time datetime="{}" data-from="{}">{}</time>"#,
            tz::iso_utc(end_ms),
            tz::iso_utc(start_ms),
            tz::end_time(
                start_ms,
                end_ms,
                self.zone.as_ref().unwrap_or(&TimeZone::UTC),
                self.clock
            )
        )
    }

    /// The zone typed times are read in, shown next to the inputs. With Auto the script writes
    /// the browser's zone over the UTC fallback.
    fn zone_label(&self) -> String {
        let name = self.zone.as_ref().map_or("UTC", tz::name);
        format!(r#"<span class="zone" data-zone-label>({name})</span>"#)
    }

    /// A `datetime-local` input in the viewer's zone. With Auto it holds UTC, and the script
    /// moves it into the browser's zone.
    fn input(&self, name: &str, ms: Option<i64>, required: bool) -> String {
        let value = match (ms, &self.zone) {
            (None, _) => String::new(),
            (Some(ms), Some(zone)) => format!(r#" value="{}""#, tz::input_in(ms, zone)),
            (Some(ms), None) => format!(
                r#" value="{}" data-utc="{}""#,
                tz::input_in(ms, &TimeZone::UTC),
                tz::iso_utc(ms)
            ),
        };
        let required = if required { " required" } else { "" };
        format!(r#"<input name="{name}" type="datetime-local"{required}{value}>"#)
    }

    /// With Auto, a form with times carries the browser's zone (filled in by the script), and
    /// says that without it the times are read as UTC.
    fn form_zone(&self) -> &'static str {
        if self.zone.is_some() {
            ""
        } else {
            r#"<input type="hidden" name="tz" value="" data-browser-tz><p class="muted small" data-nojs>Times are read as UTC: this browser did not report its time zone.</p>"#
        }
    }
}

pub struct Shell<'a> {
    pub title: &'a str,
    /// The signed-in user, for the header; `None` on the sign-in pages.
    pub user: Option<&'a User>,
    pub active: &'a str,
    pub flash: Option<Flash>,
    pub times: Times,
}

fn flash_html(flash: Option<&Flash>) -> String {
    let Some(f) = flash else {
        return String::new();
    };
    let copy = f.copy.as_ref().map_or_else(String::new, |c| {
        // A `cic://` string is longer than a line: it wraps, so none of it is hidden.
        let field = if c.len() > 64 {
            format!(
                r#"<textarea id="flash-copy" class="mono" readonly rows="2" spellcheck="false">{}</textarea>"#,
                esc(c)
            )
        } else {
            format!(
                r#"<input id="flash-copy" class="mono" readonly value="{}">"#,
                esc(c)
            )
        };
        format!(
            r#"<div class="copyrow">{field}<button type="button" class="btn" data-copy="flash-copy">Copy</button></div>"#
        )
    });
    format!(
        r#"<div class="flash {}" role="status">{}{copy}</div>"#,
        if f.ok { "ok" } else { "err" },
        esc(&f.text)
    )
}

pub fn page(shell: &Shell, body: &str) -> String {
    let nav = shell.user.map_or_else(String::new, |u| {
        let link = |href: &str, key: &str, label: &str| {
            let current = if shell.active == key {
                r#" aria-current="page""#
            } else {
                ""
            };
            format!(r#"<a href="{href}"{current}>{label}</a>"#)
        };
        let admin = if u.admin {
            format!(
                "{}{}{}",
                link("/templates", "templates", "Templates"),
                link("/accounts", "accounts", "Accounts"),
                link("/server", "server", "Server")
            )
        } else {
            String::new()
        };
        format!(
            r#"<nav>{}{admin}{}</nav><div class="who"><span>{}</span><form method="post" action="/logout"><button class="btn ghost small">Sign out</button></form></div>"#,
            link("/", "events", "Events"),
            link("/account", "account", "Account"),
            esc(&u.username)
        )
    });
    format!(
        r#"<!doctype html>
<html lang="en" data-tz="{zone}" data-clock="{clock}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title} | CIC</title>
<link rel="icon" href="/static/cic-small-mark.svg?v={v}" type="image/svg+xml">
<link rel="stylesheet" href="/static/portal.css?v={v}">
<script src="/static/portal.js?v={v}" defer></script>
</head><body>
<header class="top"><a class="brand" href="/"><img src="/static/cic-emblem.png?v={v}" alt="" width="44" height="44"><span><b>CIC</b><small>Combat Information Center</small></span></a>{nav}</header>
<main>{flash}{body}</main>
<footer>CIC relay {version}. Live cards are kept in memory only and never written.</footer>
</body></html>
"#,
        title = esc(shell.title),
        v = build_id(),
        flash = flash_html(shell.flash.as_ref()),
        version = env!("CARGO_PKG_VERSION"),
        zone = shell.times.zone.as_ref().map_or("auto", tz::name),
        clock = shell.times.clock.attr(),
    )
}

/// The centred card used by sign-in, setup and sign-up pages.
fn gate(heading: &str, lead: &str, error: Option<&str>, form: &str) -> String {
    let error = error.map_or_else(String::new, |e| {
        format!(r#"<div class="flash err" role="alert">{}</div>"#, esc(e))
    });
    format!(
        r#"<section class="gate"><img class="emblem" src="/static/cic-emblem.png?v={v}" alt="CIC emblem" width="120" height="120"><h1>{}</h1><p class="lead">{lead}</p>{error}{form}</section>"#,
        esc(heading),
        v = build_id(),
    )
}

const PASSWORD_PAIR: &str = r#"<label>Password<input name="password" type="password" autocomplete="new-password" required minlength="MINLEN"></label>
<label>Password again<input name="confirm" type="password" autocomplete="new-password" required minlength="MINLEN"></label>"#;

fn password_pair() -> String {
    PASSWORD_PAIR.replace("MINLEN", &MIN_PASSWORD.to_string())
}

pub fn login(error: Option<&str>, username: &str) -> String {
    gate(
        "Sign in",
        "The CIC portal: accounts, events and their units.",
        error,
        &format!(
            r#"<form method="post" action="/login" class="stack">
<label>Username<input name="username" autocomplete="username" required value="{}"></label>
<label>Password, or the reset code from an admin<input name="password" type="password" autocomplete="current-password" required></label>
<button class="btn primary">Sign in</button></form>
<p class="muted small">New here? <a href="/signup">Sign up with your CIC's code</a>.</p>"#,
            esc(username)
        ),
    )
}

pub fn setup(error: Option<&str>, open: bool) -> String {
    if !open {
        return gate(
            "First admin",
            "The setup code has expired. Restart the relay to print a new one on its console.",
            error,
            "",
        );
    }
    gate(
        "First admin",
        "Enter the one-time setup code from the relay's console, and choose the first admin's username and password. The code works once, for 10 minutes after the relay starts.",
        error,
        &format!(
            r#"<form method="post" action="/setup" class="stack">
<label>Setup code<input name="code" class="mono" autocomplete="off" required placeholder="XXXX-XXXX-XXXX-XXXX"></label>
<label>Username<input name="username" autocomplete="username" required pattern="[A-Za-z0-9._\-]{{3,32}}"></label>
{}
<button class="btn primary">Create the first admin</button></form>"#,
            password_pair()
        ),
    )
}

pub fn signup(error: Option<&str>, username: &str, handle: &str) -> String {
    gate(
        "Sign up",
        "Use the sign-up code your CIC shared, or an event's own code. You pick your unit and are given roles after you sign up.",
        error,
        &format!(
            r#"<form method="post" action="/signup" class="stack">
<label>Sign-up code<input name="code" class="mono" autocomplete="off" required placeholder="XXXX-XXXX-XXXX"></label>
<label>Username<input name="username" autocomplete="username" required pattern="[A-Za-z0-9._\-]{{3,32}}" value="{}"></label>
<label>Handle on fleet cards (optional; your username if empty)<input name="handle" maxlength="40" value="{}"></label>
{}
<button class="btn primary">Create my account</button></form>
<p class="muted small">Already have an account? <a href="/login">Sign in</a>.</p>"#,
            esc(username),
            esc(handle),
            password_pair()
        ),
    )
}

pub fn choose_password(error: Option<&str>, username: &str) -> String {
    gate(
        "Choose a new password",
        &format!(
            "Signed in as <b>{}</b> with a one-time code. Choose your password to carry on.",
            esc(username)
        ),
        error,
        &format!(
            r#"<form method="post" action="/choose-password" class="stack">
{}
<button class="btn primary">Save my password</button></form>"#,
            password_pair()
        ),
    )
}

pub fn message(heading: &str, text: &str) -> String {
    gate(
        heading,
        &esc(text),
        None,
        r#"<p><a href="/">Back to the portal</a></p>"#,
    )
}

/// Rows of a unit card's seating form without scripts.
const SEAT_ROWS: usize = 3;

/// The empty first choice of a unit card's member list, so a stray click moves nobody.
const CHOOSE_MEMBER: &str = "Choose member";

/// The "Length (hours)" input, 1 to 24.
fn length_input(hours: u32) -> String {
    format!(
        r#"<label>Length (hours)<input name="length" type="number" required min="{}" max="{}" step="1" value="{hours}" inputmode="numeric"></label>"#,
        LENGTH_HOURS.start(),
        LENGTH_HOURS.end()
    )
}

fn hidden(op: &str) -> String {
    format!(r#"<input type="hidden" name="op" value="{op}">"#)
}

fn hide(name: &str, value: &str) -> String {
    format!(
        r#"<input type="hidden" name="{name}" value="{}">"#,
        esc(value)
    )
}

/// How an account was made, for admins.
fn via_text(via: &Via, users: &UsersFile, events: &EventsFile) -> String {
    match via {
        Via::Setup => "setup code".to_owned(),
        Via::Migrated => "admin from before accounts".to_owned(),
        Via::CicCode { generation } => format!("CIC code #{generation}"),
        Via::EventCode { event, generation } => {
            let name = events
                .get(event)
                .map_or(event.as_str(), |e| e.name.as_str());
            format!("event code #{generation} ({})", esc(name))
        }
        Via::Admin { by } => format!(
            "added by {}",
            esc(users
                .by_id(by)
                .map_or("a deleted admin", |u| u.username.as_str()))
        ),
    }
}

/// A code generation's state: "active", or "rotated on <date>", with whom it admitted.
fn generation_status(g: &crate::codes::Generation, t: &Times) -> String {
    let state = match g.ended {
        None => r#"<span class="badge active">active</span>"#.to_owned(),
        Some(e) => format!(
            r#"<span class="badge revoked">{}</span> on {}"#,
            match e.how {
                EndHow::Rotated => "rotated",
                EndHow::Revoked => "revoked",
            },
            t.when(e.at_ms)
        ),
    };
    format!("{state}, admitted {}", g.admitted)
}

/// The panel for a sign-up code: the live code to show again, rotate and revoke, and the
/// history.
fn codes_panel(title: &str, lead: &str, action: &str, codes: &Codes, t: &Times) -> String {
    let current = codes.current().map_or_else(
        || r#"<p class="muted">No live code. Make one to let people sign up with it.</p>"#.to_owned(),
        |g| {
            format!(
                r#"<div class="copyrow"><input id="code-{n}" class="mono big" readonly value="{code}" aria-label="Live code"><button type="button" class="btn" data-copy="code-{n}">Copy</button></div><p class="muted small">Code #{n}, made {made}, admitted {admitted}.</p>"#,
                n = g.number,
                code = esc(&g.code),
                made = t.when(g.created_ms),
                admitted = g.admitted
            )
        },
    );
    let mut history = String::new();
    for g in codes.generations.iter().rev() {
        let _ = write!(
            history,
            r#"<tr><td class="num">#{}</td><td class="mono">{}</td><td>{}</td></tr>"#,
            g.number,
            esc(&g.code),
            generation_status(g, t)
        );
    }
    if history.is_empty() {
        history.push_str(r#"<tr><td colspan="3" class="empty">No codes yet.</td></tr>"#);
    }
    let rotate_label = if codes.current().is_some() {
        "Rotate"
    } else {
        "Make a code"
    };
    let revoke = if codes.current().is_some() {
        format!(
            r#"<form method="post" action="{action}" class="inline">{}<button class="btn danger">Revoke</button></form>"#,
            hidden("code_revoke")
        )
    } else {
        String::new()
    };
    format!(
        r#"<section class="panel"><h2>{title}</h2><p class="muted small">{lead}</p>{current}
<div class="row"><form method="post" action="{action}" class="inline">{rotate}<button class="btn primary">{rotate_label}</button></form>{revoke}</div>
<h4>History</h4><table class="list"><thead><tr><th class="num">Code</th><th></th><th>Status</th></tr></thead><tbody>{history}</tbody></table></section>"#,
        title = esc(title),
        rotate = hidden("code_rotate"),
    )
}

// Events.

pub struct HomeView<'a> {
    pub me: &'a User,
    pub users: &'a UsersFile,
    pub events: &'a EventsFile,
    pub now_ms: i64,
    pub times: Times,
}

/// When an event runs, for the lists: its start and end, or that it is always on.
fn event_when(e: &Event, t: &Times) -> String {
    if e.always_on {
        r#"<span class="badge always">Always on</span>"#.to_owned()
    } else {
        format!(
            r#"{}<div class="muted small">{}</div>"#,
            t.when(e.start_ms),
            t.ends(e.start_ms, e.end_ms())
        )
    }
}

fn event_row(e: &Event, extra: &str, t: &Times) -> String {
    format!(
        r#"<tr><td><a href="/events/{id}"><b>{name}</b></a><div class="muted small">{desc}</div></td><td>{state} {listed}</td><td class="when">{when}</td><td>{extra}</td></tr>"#,
        id = esc(&e.id),
        name = esc(&e.name),
        desc = esc(&e.description.chars().take(90).collect::<String>()),
        state = state_badge(e.state),
        listed = listed_badge(e.listed),
        when = event_when(e, t),
    )
}

fn event_table(rows: &str, extra_head: &str, empty: &str) -> String {
    let rows = if rows.is_empty() {
        format!(r#"<tr><td colspan="4" class="empty">{empty}</td></tr>"#)
    } else {
        rows.to_owned()
    };
    format!(
        r#"<table class="list"><thead><tr><th>Event</th><th>State</th><th>When</th><th>{extra_head}</th></tr></thead><tbody>{rows}</tbody></table>"#
    )
}

/// Where a member sits, as words: "Polaris (First Fleet)", or "Unassigned".
fn place_text(e: &Event, user: &str, users: &UsersFile) -> String {
    let Some(unit) = e.member(user).and_then(|m| m.unit.as_deref()) else {
        return if e.leads_anything(user) {
            "No seat (leads a unit)".to_owned()
        } else {
            "Unassigned".to_owned()
        };
    };
    e.ancestry(unit)
        .iter()
        .map(|u| esc(&unit_name(e, u, users)))
        .collect::<Vec<_>>()
        .join(" / ")
}

fn roles_text(e: &Event, user: &str) -> String {
    e.roles_of(user)
        .into_iter()
        .map(|r| format!(r#"<span class="role">{}{}</span>"#, role_icon(r), r.label()))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn home(v: &HomeView) -> String {
    let t = &v.times;
    let me = &v.me.id;
    let mut mine = String::new();
    let mut open = String::new();
    let mut sorted: Vec<&Event> = v.events.events.iter().collect();
    sorted.sort_by_key(|e| (!e.always_on, e.start_ms, e.id.clone()));
    let list_button = |e: &Event, op: &str, label: &str, class: &str| {
        format!(
            r#"<form method="post" action="/events/{}" class="inline">{}{}<button class="btn small {class}">{label}</button></form>"#,
            esc(&e.id),
            hidden(op),
            hide("from", "list"),
        )
    };
    for e in &sorted {
        let open_to_me = e.listed && e.state == EventState::Open && !e.is_banned(me);
        if e.always_on && open_to_me && e.member(me).is_none() {
            open.push_str(&event_row(
                e,
                &list_button(e, "signup", "Join", "primary"),
                t,
            ));
        } else if e.member(me).is_some() {
            let roles = roles_text(e, me);
            let roles = if roles.is_empty() {
                r#"<span class="muted">no role yet</span>"#.to_owned()
            } else {
                roles
            };
            let leave = if e.always_on && e.admiral.as_deref() != Some(me.as_str()) {
                list_button(e, "leave", "Leave", "ghost")
            } else {
                String::new()
            };
            let place = format!(
                r#"<div>{}</div><div class="muted small">{roles}</div>{leave}"#,
                place_text(e, me, v.users)
            );
            mine.push_str(&event_row(e, &place, t));
        } else if open_to_me {
            let link = format!(
                r#"<a class="btn small primary" href="/events/{}">Sign up</a>"#,
                esc(&e.id)
            );
            open.push_str(&event_row(e, &link, t));
        }
    }
    let all = if v.me.admin {
        let mut rows = String::new();
        for e in &sorted {
            let count = |n: usize, one: &str, many: &str| {
                format!("{n} {}", if n == 1 { one } else { many })
            };
            let counts = format!(
                "{} &middot; {}",
                count(e.members.len(), "member", "members"),
                count(e.units.len(), "unit", "units")
            );
            rows.push_str(&event_row(e, &counts, t));
        }
        let hour = v.now_ms - v.now_ms.rem_euclid(3_600_000);
        format!(
            r#"<div class="cols"><section class="panel grow"><h2>All events</h2>{table}</section>
<div class="side"><section class="panel"><h2>New event</h2><form method="post" action="/events" class="stack">
<label>Name<input name="name" required maxlength="40"></label>
<label>Description<textarea name="description" rows="3" maxlength="500"></textarea></label>
<label><span>Starts {zone}</span>{start}</label>{form_zone}
{length}
<label class="check"><input type="checkbox" name="listed" value="on" checked> Published: any CIC member can sign up from the list</label>
<button class="btn primary">Create as draft</button></form><p class="muted small">Or start from a saved event on the <a href="/templates">Templates</a> page.</p></section>
<section class="panel"><h2>New always-on event</h2><p class="muted small">No start and no end, never cleared. Open at once: any CIC member joins and leaves from this list at any time, into its Org unit.</p><form method="post" action="/events" class="stack">{always}
<label>Name<input name="name" required maxlength="40"></label>
<label>Description<textarea name="description" rows="2" maxlength="500"></textarea></label>
<label class="check"><input type="checkbox" name="listed" value="on" checked> Published: listed for every CIC member to join</label>
<button class="btn primary">Create always-on event</button></form></section></div></div>"#,
            always = hide("kind", "always_on"),
            table = event_table(&rows, "Size", "No events yet. Create one to start."),
            zone = t.zone_label(),
            start = t.input("start", Some(hour + 3_600_000), true),
            form_zone = t.form_zone(),
            length = length_input(DEFAULT_LENGTH_HOURS),
        )
    } else {
        String::new()
    };
    format!(
        r#"<div class="pagehead"><h1>Events</h1><p class="muted">Each event is its own fleet: members of one never see another's cards.</p></div>
<section class="panel"><h2>Your events</h2>{mine}</section>
<div class="cols"><section class="panel grow"><h2>Open for sign-up</h2>{open}</section>
<section class="panel side"><h2>Event code</h2><p class="muted small">Some events are not published. Their admiral shares a code instead.</p><form method="post" action="/join" class="row"><input name="code" class="mono" required placeholder="XXXX-XXXX-XXXX" aria-label="Event code"><button class="btn">Sign up</button></form></section></div>
{all}"#,
        mine = event_table(
            &mine,
            "Your place",
            "You are not signed up for any event yet."
        ),
        open = event_table(&open, "", "No published event is open right now."),
    )
}

/// A unit's name as people see it: a squadron's ship carries its pilot's handle.
fn unit_name(e: &Event, u: &Unit, users: &UsersFile) -> String {
    if e.is_squadron_ship(u)
        && let Some(pilot) = u.lead.as_deref().and_then(|p| users.by_id(p))
    {
        return format!("{}'s ship", pilot.handle);
    }
    u.name.clone()
}

pub struct EventView<'a> {
    pub event: &'a Event,
    pub users: &'a UsersFile,
    pub me: &'a User,
    /// Members with a Hardpoint attached to this event now.
    pub connected: &'a HashSet<String>,
    pub now_ms: i64,
    pub times: Times,
    /// Days the event is kept after its end.
    pub keep_days: u32,
    /// Set just after a kick, for whoever runs the event.
    pub kicked: Option<KickPrompt<'a>>,
}

/// Who was kicked, and the CIC code when the viewer is an admin.
pub struct KickPrompt<'a> {
    pub user: &'a User,
    pub banned_ms: i64,
    pub cic_code: Option<&'a Codes>,
}

/// One line of the kick prompt for one code: its rotate button, or why it needs none. `None`
/// when the code never existed, so it cannot have let anyone in.
fn kick_code_line(
    codes: &Codes,
    banned_ms: i64,
    name: &str,
    form: impl FnOnce() -> String,
) -> Option<String> {
    if codes.generations.is_empty() {
        return None;
    }
    Some(match codes.current() {
        Some(g) if g.created_ms > banned_ms => {
            format!(r#"<span class="muted">{name}: rotated since the kick.</span>"#)
        }
        Some(_) => form(),
        None => format!(r#"<span class="muted">{name}: no live code.</span>"#),
    })
}

/// The prompt to rotate the codes a kicked member may know. Empty when no code applies.
fn kick_panel(v: &EventView, k: &KickPrompt) -> String {
    let e = v.event;
    let base = v.base();
    let kicked = hide("kicked", &k.user.id);
    let cic = k.cic_code.and_then(|codes| {
        kick_code_line(codes, k.banned_ms, "CIC invite code", || {
            format!(
                r#"<form method="post" action="{base}" class="inline">{}{kicked}<button class="btn primary">Rotate the CIC invite code</button></form>"#,
                hidden("cic_code_rotate")
            )
        })
    });
    let event_code = (!e.listed)
        .then(|| {
            kick_code_line(&e.code, k.banned_ms, "Event sign-up code", || {
                format!(
                    r#"<form method="post" action="{base}" class="inline">{}{kicked}<button class="btn primary">Rotate this event's sign-up code</button></form>"#,
                    hidden("code_rotate")
                )
            })
        })
        .flatten();
    if cic.is_none() && event_code.is_none() {
        return String::new();
    }
    format!(
        r#"<section class="panel"><h2>After the kick</h2><p>{handle} was kicked. They may still know a code that let them in; rotate it so it stops working. Nothing rotates by itself.</p><div class="row">{cic}{event_code}</div></section>"#,
        handle = esc(&k.user.handle),
        cic = cic.unwrap_or_default(),
        event_code = event_code.unwrap_or_default(),
    )
}

impl EventView<'_> {
    fn actor(&self) -> Actor<'_> {
        Actor {
            user: &self.me.id,
            admin: self.me.admin,
        }
    }

    fn power(&self) -> Power {
        self.event.power(self.actor())
    }

    fn base(&self) -> String {
        format!("/events/{}", esc(&self.event.id))
    }

    /// Who someone is: their top role's icon, handle and username.
    fn person(&self, user: &str) -> String {
        let icon = self.event.top_role(user).map(role_icon).unwrap_or_default();
        match self.users.by_id(user) {
            Some(u) => format!(
                r#"<span class="person">{icon}<span class="handle">{}</span><span class="fp">{}</span></span>"#,
                esc(&u.handle),
                esc(&u.username)
            ),
            None => r#"<span class="person muted">(deleted account)</span>"#.to_owned(),
        }
    }

    fn holder(&self, user: Option<&str>, unfilled: &str) -> String {
        user.map_or_else(
            || format!(r#"<span class="unfilled">{unfilled}</span>"#),
            |u| self.person(u),
        )
    }

    /// The event's members, by handle, as options, with `selected` chosen.
    fn member_options(&self, none: Option<&str>, selected: Option<&str>) -> String {
        let mut members: Vec<(&str, &User)> = self
            .event
            .members
            .iter()
            .filter_map(|m| self.users.by_id(&m.user).map(|u| (m.user.as_str(), u)))
            .collect();
        members.sort_by_key(|(_, u)| u.handle.to_ascii_lowercase());
        let mut out = none.map_or_else(String::new, |n| {
            format!(r#"<option value="">{}</option>"#, esc(n))
        });
        for (id, u) in members {
            let _ = write!(
                out,
                r#"<option value="{}"{}>{} ({})</option>"#,
                esc(id),
                if selected == Some(id) {
                    " selected"
                } else {
                    ""
                },
                esc(&u.handle),
                esc(&u.username)
            );
        }
        out
    }

    /// The seats `actor` may put someone in, under `within` (or anywhere), as options.
    fn place_options(&self, within: Option<&str>) -> String {
        let e = self.event;
        let actor = self.actor();
        let scope = within.map(|w| e.subtree(w));
        let mut out = String::new();
        for u in &e.units {
            if scope.as_ref().is_some_and(|s| !s.contains(&u.id)) || !e.commands(actor, &u.id) {
                continue;
            }
            let name = esc(&unit_name(e, u, self.users));
            let seats: &[(&str, &str)] = match u.kind {
                UnitKind::Ship if e.is_squadron_ship(u) => &[("copilot", "Copilot")],
                UnitKind::Ship => &[("pilot", "Pilot"), ("copilot", "Copilot"), ("crew", "Crew")],
                UnitKind::Squadron => &[("pilot", "Pilot (own ship)")],
                UnitKind::Squad => &[("soldier", "Soldier")],
                _ => &[],
            };
            for (seat, label) in seats {
                // A unit card names its unit already: only the seat, and on a squadron's card
                // a ship's copilot seat by its pilot.
                let text = match within {
                    None => format!("{name}: {label}"),
                    Some(w) if w == u.id => (*label).to_owned(),
                    Some(_) => match u.lead.as_deref().and_then(|p| self.users.by_id(p)) {
                        Some(pilot) => format!("{label} to {}", esc(&pilot.handle)),
                        None => (*label).to_owned(),
                    },
                };
                let _ = write!(
                    out,
                    r#"<option value="{}:{seat}">{text}</option>"#,
                    esc(&u.id)
                );
            }
        }
        out
    }

    /// Seating on a unit card: several rows of member and seat, saved at once, all or none.
    /// Without scripts it has [`SEAT_ROWS`] rows; the script adds more.
    fn seat_form(&self, within: Option<&str>, button: &str) -> String {
        let places = self.place_options(within);
        if places.is_empty() || self.event.members.is_empty() {
            return String::new();
        }
        let members = self.member_options(Some(CHOOSE_MEMBER), None);
        let mut rows = String::new();
        for i in 0..SEAT_ROWS {
            let _ = write!(
                rows,
                r#"<div class="addrole" data-row><select name="user_{i}" aria-label="Member">{members}</select><select name="place_{i}" aria-label="Seat">{places}</select></div>"#
            );
        }
        format!(
            r#"<form method="post" action="{}" class="seatbatch">{}{rows}<div class="row"><button type="button" class="btn small ghost" data-add-row="{max}" hidden>Add another</button><button class="btn small">{button}</button></div></form>"#,
            self.base(),
            hidden("seat_batch"),
            max = crate::events::MAX_SEAT_ROWS,
        )
    }

    fn unseat_button(&self, user: &str, unit: &str) -> String {
        if !self.event.commands(self.actor(), unit) {
            return String::new();
        }
        format!(
            r#"<form method="post" action="{}" class="inline">{}{}<button class="x" title="Move to Unassigned" aria-label="Move to Unassigned">&times;</button></form>"#,
            self.base(),
            hidden("unseat"),
            hide("user", user)
        )
    }

    fn seated(&self, unit: &str) -> Vec<&crate::events::Member> {
        self.event
            .members
            .iter()
            .filter(|m| m.unit.as_deref() == Some(unit))
            .collect()
    }

    /// Whether to show `u` to a commander: it is theirs, above theirs, or under theirs.
    fn shown(&self, u: &Unit) -> bool {
        let e = self.event;
        let actor = self.actor();
        self.power() <= Power::Admiral || e.subtree(&u.id).iter().any(|x| e.commands(actor, x))
    }

    fn unit_card(&self, u: &Unit) -> String {
        let e = self.event;
        let actor = self.actor();
        let base = self.base();
        let id = esc(&u.id);
        let edit = e.commands_parent(actor, u);
        let squadron_ship = e.is_squadron_ship(u);
        let title = if edit && !squadron_ship {
            format!(
                r#"<form method="post" action="{base}" class="rename">{}{}<input name="name" value="{}" aria-label="{} name" maxlength="40"><button class="btn small ghost">Rename</button></form><form method="post" action="{base}" class="inline">{}{}<button class="x" title="Remove {kind}" aria-label="Remove {kind}">&times;</button></form>"#,
                hidden("unit_rename"),
                hide("unit", &u.id),
                esc(&u.name),
                u.kind.label(),
                hidden("unit_remove"),
                hide("unit", &u.id),
                kind = u.kind.label().to_ascii_lowercase(),
            )
        } else {
            format!(
                r#"<b class="uname">{}</b>"#,
                esc(&unit_name(e, u, self.users))
            )
        };
        let role = e.lead_role(u);
        let lead_form = if edit && !squadron_ship && !e.members.is_empty() {
            format!(
                r#"<form method="post" action="{base}" class="addrole">{}{}<select name="user" aria-label="{label}">{}</select><button class="btn small">Set</button></form>"#,
                hidden("lead"),
                hide("unit", &u.id),
                self.member_options(Some(CHOOSE_MEMBER), None),
                label = role.label(),
            )
        } else {
            String::new()
        };
        let unfill = if lead_form.is_empty() || u.lead.is_none() {
            String::new()
        } else {
            format!(
                r#"<form method="post" action="{base}" class="inline">{}{}<button class="x" title="Remove the {r}" aria-label="Remove the {r}">&times;</button></form>"#,
                hidden("unlead"),
                hide("unit", &u.id),
                r = role.label(),
            )
        };
        let lead = format!(
            r#"<div class="lead"><span class="role">{}{}</span>{}{unfill}{lead_form}</div>"#,
            role_icon(role),
            role.label(),
            self.holder(u.lead.as_deref(), "role unfilled"),
        );
        let add_child = |kind: UnitKind, placeholder: &str| {
            if !e.commands(actor, &u.id) {
                return String::new();
            }
            format!(
                r#"<form method="post" action="{base}" class="row add">{}{}{}<input name="name" placeholder="{placeholder}" required maxlength="40" aria-label="New {k} name"><button class="btn small">Add {k}</button></form>"#,
                hidden("unit_add"),
                hide("kind", kind.id()),
                hide("parent", &u.id),
                k = kind.label().to_ascii_lowercase(),
            )
        };
        let children = |e: &Event| -> String {
            e.children(Some(&u.id))
                .filter(|c| self.shown(c))
                .map(|c| self.unit_card(c))
                .collect()
        };
        let body = match u.kind {
            UnitKind::Fleet => format!(
                r#"<div class="units">{}</div>{}"#,
                children(e),
                add_child(UnitKind::Ship, "New ship, such as Polaris")
            ),
            UnitKind::Wing => format!(
                r#"<div class="units">{}</div>{}"#,
                children(e),
                add_child(UnitKind::Squadron, "New squadron, such as Red")
            ),
            UnitKind::Ground => format!(
                r#"<div class="units">{}</div>{}"#,
                children(e),
                add_child(UnitKind::Squad, "New squad, such as Alpha")
            ),
            UnitKind::Squadron => {
                let mut ships = String::new();
                for ship in e.children(Some(&u.id)) {
                    let copilot = self
                        .seated(&ship.id)
                        .into_iter()
                        .find(|m| m.seat == Some(crate::events::Seat::Copilot));
                    let pilot = ship.lead.as_deref().unwrap_or_default();
                    let _ = write!(
                        ships,
                        r#"<li><span class="seatrow">{}{}</span><span class="seatrow muted small">Copilot: {}{}</span></li>"#,
                        self.person(pilot),
                        self.unseat_button(pilot, &ship.id),
                        copilot.map_or_else(|| "none".to_owned(), |m| self.person(&m.user)),
                        copilot.map_or_else(String::new, |m| self.unseat_button(&m.user, &ship.id)),
                    );
                }
                if ships.is_empty() {
                    ships.push_str(r#"<li class="empty">No pilots yet</li>"#);
                }
                format!(
                    r#"<h4>{} Ships, one per pilot <span class="count">{}</span></h4><ul class="people">{ships}</ul>{}"#,
                    role_icon(Role::Pilot),
                    e.children(Some(&u.id)).count(),
                    self.seat_form(Some(&u.id), "Seat")
                )
            }
            UnitKind::Ship if squadron_ship => String::new(),
            UnitKind::Ship => {
                let seated = self.seated(&u.id);
                let in_seat = |s| seated.iter().find(|m| m.seat == Some(s)).copied();
                let seat_line = |role: Role, m: Option<&crate::events::Member>, none: &str| {
                    format!(
                        r#"<li><span class="role">{}{}</span>{}{}</li>"#,
                        role_icon(role),
                        role.label(),
                        m.map_or_else(
                            || format!(r#"<span class="unfilled">{none}</span>"#),
                            |m| self.person(&m.user)
                        ),
                        m.map_or_else(String::new, |m| self.unseat_button(&m.user, &u.id)),
                    )
                };
                let mut crew = String::new();
                for m in seated
                    .iter()
                    .filter(|m| m.seat == Some(crate::events::Seat::Crew))
                {
                    let _ = write!(
                        crew,
                        "<li>{}{}</li>",
                        self.person(&m.user),
                        self.unseat_button(&m.user, &u.id)
                    );
                }
                if crew.is_empty() {
                    crew.push_str(r#"<li class="empty">No crew yet</li>"#);
                }
                format!(
                    r#"<ul class="people seats">{}{}</ul><h4>{} Crew <span class="count">{}</span></h4><ul class="people">{crew}</ul>{}"#,
                    seat_line(
                        Role::Pilot,
                        in_seat(crate::events::Seat::Pilot),
                        "role unfilled"
                    ),
                    seat_line(Role::Copilot, in_seat(crate::events::Seat::Copilot), "none"),
                    role_icon(Role::Crew),
                    seated
                        .iter()
                        .filter(|m| m.seat == Some(crate::events::Seat::Crew))
                        .count(),
                    self.seat_form(Some(&u.id), "Seat"),
                )
            }
            UnitKind::Squad => {
                let mut soldiers = String::new();
                for m in self.seated(&u.id) {
                    let _ = write!(
                        soldiers,
                        "<li>{}{}</li>",
                        self.person(&m.user),
                        self.unseat_button(&m.user, &u.id)
                    );
                }
                if soldiers.is_empty() {
                    soldiers.push_str(r#"<li class="empty">No soldiers yet</li>"#);
                }
                format!(
                    r#"<h4>{} Soldiers <span class="count">{}</span></h4><ul class="people">{soldiers}</ul>{}"#,
                    role_icon(Role::Soldier),
                    self.seated(&u.id).len(),
                    self.seat_form(Some(&u.id), "Seat")
                )
            }
        };
        format!(
            r#"<section class="unit unit-{kind}" id="unit-{id}"><header><span class="kind">{label}</span>{title}</header>{lead}{body}</section>"#,
            kind = u.kind.id(),
            label = u.kind.label(),
        )
    }

    fn structure(&self) -> String {
        let e = self.event;
        let base = self.base();
        let runs = self.power() <= Power::Admiral;
        let admiral_form = if self.me.admin {
            let mut options = r#"<option value="">Role unfilled</option>"#.to_owned();
            let mut users: Vec<&User> = self.users.users.iter().filter(|u| !u.revoked).collect();
            users.sort_by_key(|u| u.handle.to_ascii_lowercase());
            for u in users {
                let _ = write!(
                    options,
                    r#"<option value="{}"{}>{} ({})</option>"#,
                    esc(&u.id),
                    if e.admiral.as_deref() == Some(u.id.as_str()) {
                        " selected"
                    } else {
                        ""
                    },
                    esc(&u.handle),
                    esc(&u.username)
                );
            }
            format!(
                r#"<form method="post" action="{base}" class="addrole">{}<select name="user" aria-label="Admiral">{options}</select><button class="btn small">Set admiral</button></form>"#,
                hidden("admiral")
            )
        } else if e.admiral.as_deref() == Some(self.me.id.as_str()) {
            r#"<span class="muted small">You are the admiral. An admin can hand the role to someone else.</span>"#.to_owned()
        } else {
            String::new()
        };
        let tops: String = [UnitKind::Fleet, UnitKind::Wing, UnitKind::Ground]
            .into_iter()
            .flat_map(|k| e.children(None).filter(move |u| u.kind == k))
            .filter(|u| self.shown(u))
            .map(|u| self.unit_card(u))
            .collect();
        let tops = if tops.is_empty() {
            r#"<p class="muted">No units yet.</p>"#.to_owned()
        } else {
            tops
        };
        let add_top = if runs {
            format!(
                r#"<form method="post" action="{base}" class="row add">{}<select name="kind" aria-label="Kind"><option value="fleet">Fleet</option><option value="wing">Wing</option><option value="ground">Ground</option></select><input name="name" placeholder="Name, such as First Fleet" required maxlength="40" aria-label="New unit name"><button class="btn">Add</button></form>"#,
                hidden("unit_add")
            )
        } else {
            String::new()
        };
        let mut unassigned = String::new();
        let places = self.place_options(None);
        for m in e.unassigned() {
            let form = if places.is_empty() {
                String::new()
            } else {
                format!(
                    r#"<form method="post" action="{base}" class="addrole">{}{}<select name="place" aria-label="Seat">{places}</select><button class="btn small">Seat</button></form>"#,
                    hidden("seat"),
                    hide("user", &m.user)
                )
            };
            let link = if self.connected.contains(&m.user) {
                r#"<span class="badge active">connected</span>"#
            } else {
                r#"<span class="badge unlisted">not connected</span>"#
            };
            let _ = write!(
                unassigned,
                r#"<li><span class="seatrow">{}{link}</span>{form}</li>"#,
                self.person(&m.user)
            );
        }
        if unassigned.is_empty() {
            unassigned.push_str(r#"<li class="empty">Nobody is waiting for a unit.</li>"#);
        }
        let legend: String = Role::ALL
            .iter()
            .map(|r| format!("<span>{}{}</span>", role_icon(*r), r.label()))
            .collect();
        format!(
            r#"<section class="panel"><h2>Structure</h2><div class="legend">{legend}</div>
<div class="admiral"><div class="lead"><span class="role">{ia}Admiral</span>{admiral}</div>{admiral_form}</div>
{add_top}<div class="units top">{tops}</div></section>
<section class="panel"><h2>Unassigned <span class="count">{n}</span></h2><p class="muted small">Signed up, in no ship or squad yet. Names, handles and whether Hardpoint is connected only: until they are seated, a member's card reaches only that member.</p><ul class="people">{unassigned}</ul></section>"#,
            ia = role_icon(Role::Admiral),
            admiral = self.holder(e.admiral.as_deref(), "role unfilled"),
            n = e.unassigned().count(),
        )
    }

    fn members_panel(&self) -> String {
        let e = self.event;
        let base = self.base();
        let t = &self.times;
        let mut rows = String::new();
        for m in &e.members {
            let via = match &m.via {
                JoinVia::List => "from the list".to_owned(),
                JoinVia::Code { generation } => format!("event code #{generation}"),
                JoinVia::Added { by } => format!(
                    "added by {}",
                    esc(self
                        .users
                        .by_id(by)
                        .map_or("a deleted account", |u| u.username.as_str()))
                ),
            };
            let actions = if e.admiral.as_deref() == Some(m.user.as_str()) {
                r#"<span class="muted small">admiral</span>"#.to_owned()
            } else {
                format!(
                    r#"<form method="post" action="{base}" class="inline">{}{u}<button class="btn small ghost">Remove</button></form><form method="post" action="{base}" class="inline">{}{u}<button class="btn small danger">Kick</button></form>"#,
                    hidden("remove"),
                    hidden("kick"),
                    u = hide("user", &m.user),
                )
            };
            let _ = write!(
                rows,
                r#"<tr><td>{}</td><td>{}</td><td>{}</td><td>{}<div class="muted small">{via}</div></td><td class="actions">{actions}</td></tr>"#,
                self.person(&m.user),
                place_text(e, &m.user, self.users),
                roles_text(e, &m.user),
                t.when(m.joined_ms),
            );
        }
        if rows.is_empty() {
            rows.push_str(
                r#"<tr><td colspan="5" class="empty">Nobody has signed up yet.</td></tr>"#,
            );
        }
        let mut bans = String::new();
        for b in &e.bans {
            let name = self
                .users
                .by_id(&b.user)
                .map_or("(deleted account)", |u| u.username.as_str());
            let _ = write!(
                bans,
                r#"<li><span class="person"><span class="handle">{}</span></span><span class="muted small">kicked {}</span><form method="post" action="{base}" class="inline">{}{}<button class="btn small ghost">Lift ban</button></form></li>"#,
                esc(name),
                t.when(b.banned_ms),
                hidden("unban"),
                hide("user", &b.user),
            );
        }
        let bans = if bans.is_empty() {
            String::new()
        } else {
            format!(r#"<h3>Kicked</h3><ul class="people">{bans}</ul>"#)
        };
        let picker = if self.me.admin {
            let mut options = r#"<option value="">Choose a known user</option>"#.to_owned();
            let mut users: Vec<&User> = self
                .users
                .users
                .iter()
                .filter(|u| !u.revoked && e.member(&u.id).is_none())
                .collect();
            users.sort_by_key(|u| u.handle.to_ascii_lowercase());
            for u in users {
                let _ = write!(
                    options,
                    r#"<option value="{}">{} ({})</option>"#,
                    esc(&u.id),
                    esc(&u.handle),
                    esc(&u.username)
                );
            }
            format!(
                r#"<select name="user" aria-label="Known user">{options}</select><span class="muted small">or</span>"#
            )
        } else {
            String::new()
        };
        format!(
            r#"<section class="panel"><h2>Members <span class="count">{n}</span></h2>
<form method="post" action="{base}" class="row add">{op}{picker}<input name="username" placeholder="Exact username" aria-label="Exact username" autocomplete="off"><button class="btn">Add to event</button></form>
<table class="list"><thead><tr><th>Member</th><th>Place</th><th>Roles</th><th>Joined</th><th></th></tr></thead><tbody>{rows}</tbody></table>{bans}</section>"#,
            n = e.members.len(),
            op = hidden("add_user"),
        )
    }

    /// Whether and how the event repeats, for admins.
    fn repeat_panel(&self) -> String {
        let e = self.event;
        let r = e.repeat.as_ref();
        let every = match r.map(|r| r.every_days) {
            None => "none",
            Some(1) => "day",
            Some(7) => "week",
            Some(14) => "2weeks",
            Some(_) => "days",
        };
        let every_options: String = [
            ("none", "Does not repeat"),
            ("day", "Every day"),
            ("week", "Every week"),
            ("2weeks", "Every 2 weeks"),
            ("days", "Every N days"),
        ]
        .iter()
        .map(|(value, label)| option(value, label, *value == every))
        .collect();
        let times = r.and_then(|r| r.times);
        let ends_options = format!(
            "{}{}",
            option("never", "Never", times.is_none()),
            option("after", "After N times", times.is_some())
        );
        let now = r.map_or_else(
            || "This event does not repeat.".to_owned(),
            |r| format!("Repeats {}.", esc(&r.text())),
        );
        format!(
            r#"<section class="panel"><h2>Repeats</h2><p class="muted small">{now} When an occurrence ends, the next is made at its start plus the period, already open, with the same units. Only the next one exists at a time. Codes and bans do not carry over.</p><form method="post" action="{base}" class="grid2">{op}
<label>Repeats<select name="every">{every_options}</select></label>
<label>N days ({dlo} to {dhi})<input name="days" type="number" min="{dlo}" max="{dhi}" step="1" value="{days}" inputmode="numeric"></label>
<label>Ends<select name="ends">{ends_options}</select></label>
<label>N times, this one included ({tlo} to {thi})<input name="times" type="number" min="{tlo}" max="{thi}" step="1" value="{times}" inputmode="numeric"></label>
<label class="check"><input type="checkbox" name="keep_members" value="on"{keep}> Keep members for the next time: their units, seats, roles and the admiral</label>
<div><button class="btn">Save repeat</button></div></form></section>"#,
            base = self.base(),
            op = hidden("repeat"),
            days = r.map_or(7, |r| r.every_days),
            dlo = REPEAT_DAYS.start(),
            dhi = REPEAT_DAYS.end(),
            times = times.unwrap_or(4),
            tlo = REPEAT_TIMES.start(),
            thi = REPEAT_TIMES.end(),
            keep = if r.is_some_and(|r| r.keep_members) {
                " checked"
            } else {
                ""
            },
        )
    }

    /// Saving the event as a template, for admins.
    fn template_panel(&self) -> String {
        format!(
            r#"<section class="panel"><h2>Save as template</h2><p class="muted small">Saves the name, description, length, publishing and the units with their seats, to make new events from on the <a href="/templates">Templates</a> page. Codes and bans are never saved.</p><form method="post" action="{base}" class="stack">{op}
<label>Template name<input name="template_name" required maxlength="40" value="{name}"></label>
<label class="check"><input type="checkbox" name="keep_members" value="on"> Include assigned members and roles: who sits where, the leads and the admiral</label>
<div><button class="btn">Save as template</button></div></form></section>"#,
            base = self.base(),
            op = hidden("template_save"),
            name = esc(&self.event.name),
        )
    }

    fn details_panel(&self) -> String {
        let e = self.event;
        let base = self.base();
        let t = &self.times;
        if e.always_on {
            return format!(
                r#"<section class="panel"><h2>Details</h2><form method="post" action="{base}" class="grid2">{edit}
<label>Name<input name="name" required maxlength="40" value="{name}"></label>
<label>Description<textarea name="description" rows="2" maxlength="500">{desc}</textarea></label>
<label class="check"><input type="checkbox" name="listed" value="on"{listed}> Published: listed for every CIC member to join (off: by event code, or added by an admin or the admiral)</label>
<div><button class="btn">Save details</button></div></form></section>
<section class="panel danger-zone"><h2>Delete event</h2><p class="muted small">An always-on event is never cleared by itself. Deleting it removes its units, roles, codes and members. Accounts stay. Enter your password to confirm.</p><form method="post" action="{base}" class="row">{delete}<input name="password" type="password" autocomplete="current-password" required placeholder="Your password" aria-label="Your password"><button class="btn danger">Delete event</button></form></section>"#,
                edit = hidden("edit"),
                name = esc(&e.name),
                desc = esc(&e.description),
                listed = if e.listed { " checked" } else { "" },
                delete = hidden("delete"),
            );
        }
        format!(
            r#"<section class="panel"><h2>Details</h2><form method="post" action="{base}" class="grid2">{edit}
<label>Name<input name="name" required maxlength="40" value="{name}"></label>
<label><span>Starts {zone}</span>{start_in}</label>
<label>Description<textarea name="description" rows="2" maxlength="500">{desc}</textarea></label>
{length}{form_zone}
<label class="check"><input type="checkbox" name="listed" value="on"{listed}> Published: any CIC member can sign up from the list (off: by event code, or added by an admin or the admiral)</label>
<div><button class="btn">Save details</button></div></form></section>
<section class="panel danger-zone"><h2>Delete event</h2><p class="muted small">Deletes the event with its units, roles, codes and members. Accounts stay. Enter your password to confirm.</p><form method="post" action="{base}" class="row">{delete}<input name="password" type="password" autocomplete="current-password" required placeholder="Your password" aria-label="Your password"><button class="btn danger">Delete event</button></form></section>"#,
            edit = hidden("edit"),
            name = esc(&e.name),
            desc = esc(&e.description),
            zone = t.zone_label(),
            start_in = t.input("start", Some(e.start_ms), true),
            length = length_input(e.length_hours),
            form_zone = t.form_zone(),
            listed = if e.listed { " checked" } else { "" },
            delete = hidden("delete"),
        )
    }

    /// The viewer's own sign-up: their place, choosing a unit, leaving, and where Hardpoint
    /// connects from.
    fn mine(&self) -> String {
        let e = self.event;
        let me = &self.me.id;
        let Some(m) = e.member(me) else {
            return String::new();
        };
        let base = self.base();
        let roles = roles_text(e, me);
        let roles = if roles.is_empty() {
            r#"<span class="muted">No role yet. The admiral or your commander assigns roles.</span>"#.to_owned()
        } else {
            roles
        };
        let choose = if m.unit.is_none() {
            let mut options = String::new();
            for u in e.choosable() {
                let _ = write!(
                    options,
                    r#"<option value="{}">{} ({})</option>"#,
                    esc(&u.id),
                    esc(&unit_name(e, u, self.users)),
                    u.kind.label()
                );
            }
            if options.is_empty() {
                r#"<p class="muted small">There are no units to choose yet. Come back once there are, or wait to be assigned.</p>"#.to_owned()
            } else {
                format!(
                    r#"<form method="post" action="{base}" class="row">{}<select name="unit" aria-label="Unit">{options}</select><button class="btn primary">Choose this unit</button></form>"#,
                    hidden("choose")
                )
            }
        } else {
            String::new()
        };
        let leave = if e.admiral.as_deref() == Some(me.as_str()) {
            String::new()
        } else {
            format!(
                r#"<form method="post" action="{base}" class="inline">{}<button class="btn small ghost">Leave this event</button></form>"#,
                hidden("leave")
            )
        };
        let connect = if crate::fleet::attachable(e, me) {
            r#"<span class="muted small">To connect Hardpoint, make a connection code on your <a href="/account">Account</a> page; Hardpoint offers the events you are signed up for.</span>"#
        } else {
            r#"<span class="muted small">Hardpoint connects to this event while it is open, with a connection code from your <a href="/account">Account</a> page.</span>"#
        };
        let mut mates = String::new();
        for unit in e.visible_units(me) {
            let Some(u) = e.unit(&unit) else { continue };
            let people: Vec<String> = self
                .seated(&unit)
                .iter()
                .map(|m| self.person(&m.user))
                .collect();
            if people.is_empty() {
                continue;
            }
            let _ = write!(
                mates,
                r#"<li><b>{}</b> {}</li>"#,
                esc(&unit_name(e, u, self.users)),
                people.join(" ")
            );
        }
        let mates = if mates.is_empty() || self.power() <= Power::Admiral {
            String::new()
        } else {
            format!(r#"<h4>Who you see on event day</h4><ul class="people mates">{mates}</ul>"#)
        };
        format!(
            r#"<section class="panel"><h2>Your sign-up</h2><dl class="facts"><dt>Place</dt><dd>{place}</dd><dt>Roles</dt><dd>{roles}</dd></dl>{choose}{mates}
<div class="row hardpoint">{connect}{leave}</div></section>"#,
            place = place_text(e, me, self.users),
        )
    }
}

pub fn event(v: &EventView) -> String {
    let e = v.event;
    let base = v.base();
    let power = v.power();
    let t = &v.times;
    let runs = power <= Power::Admiral;
    let state_actions = if runs {
        match e.state {
            EventState::Draft | EventState::Closed => format!(
                r#"<form method="post" action="{base}" class="inline">{}<button class="btn primary">{}</button></form>"#,
                hidden("open"),
                if e.state == EventState::Draft {
                    "Open for sign-up"
                } else {
                    "Reopen"
                }
            ),
            EventState::Open => format!(
                r#"<form method="post" action="{base}" class="inline">{}<button class="btn">Close event</button></form>"#,
                hidden("close")
            ),
        }
    } else {
        String::new()
    };
    let crumb = r#"<p class="crumb"><a href="/">Events</a> /</p>"#;
    let live = if e.member(&v.me.id).is_some() {
        format!(r#"<a class="btn" href="{base}/live">Live board</a>"#)
    } else {
        String::new()
    };
    let when = if e.always_on {
        format!(
            r#"<span class="badge always">Always on</span> &middot; {} joined &middot; members join and leave at any time"#,
            e.members.len()
        )
    } else {
        let repeats = e.repeat.as_ref().map_or_else(String::new, |r| {
            format!(" &middot; repeats {}", esc(&r.text()))
        });
        format!(
            "{start}, {end} &middot; {n} signed up{repeats} &middot; data is deleted {keep} days after the end",
            start = t.when(e.start_ms),
            end = t.ends(e.start_ms, e.end_ms()),
            n = e.members.len(),
            keep = v.keep_days,
        )
    };
    let head = format!(
        r#"<div class="pagehead">{crumb}<h1>{name} {state} {listed}</h1><p class="muted">{desc}</p><p class="muted small">{when}</p><div class="actions">{live}{state_actions}</div></div>"#,
        name = esc(&e.name),
        state = state_badge(e.state),
        listed = listed_badge(e.listed),
        desc = esc(&e.description),
    );
    if power == Power::None {
        return format!("{head}{}", sign_up_panel(v));
    }
    let mut body = head;
    if let Some(k) = v.kicked.as_ref().filter(|_| runs) {
        body.push_str(&kick_panel(v, k));
    }
    body.push_str(&v.mine());
    if power <= Power::Commander {
        body.push_str(&v.structure());
    }
    if runs {
        body.push_str(&v.members_panel());
        body.push_str(&codes_panel(
            "Event code",
            "For an unlisted event, or a one-off guest: a signed-in user enters it under Events; a new user can sign up to the CIC with it and land here in one step. Rotating or revoking stops new sign-ups only.",
            &base,
            &e.code,
            t,
        ));
    }
    if v.me.admin {
        if !e.always_on {
            body.push_str(&v.repeat_panel());
            body.push_str(&v.template_panel());
        }
        body.push_str(&v.details_panel());
    }
    body
}

/// Where the Live page's data comes from: the relay's stream, or (debug builds only) a fixture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feed {
    Live,
    Mock,
}

pub const LIVE_FIXTURE: &str = "/dev/live-fixture.json";

pub struct LiveView<'a> {
    pub event: &'a Event,
    pub me: &'a User,
    pub feed: Feed,
}

/// The Live page's shell: the board is drawn by `dashboard.js` from the feed, so the HTML holds
/// ids only.
pub fn live(v: &LiveView) -> String {
    let e = v.event;
    let base = format!("/events/{}", esc(&e.id));
    let (feed, mock) = match v.feed {
        Feed::Live => ("live", String::new()),
        Feed::Mock => (
            "mock",
            format!(
                r#"<script src="/static/dev/cic-feed-mock.js?v={}" defer></script>"#,
                build_id()
            ),
        ),
    };
    let fixture = if v.feed == Feed::Mock {
        format!(r#" data-fixture="{LIVE_FIXTURE}""#)
    } else {
        String::new()
    };
    format!(
        r#"<link rel="stylesheet" href="/static/vendor/gridstack/gridstack.min.css?v={v}"><link rel="stylesheet" href="/static/cic-live.css?v={v}">
<div class="livehead"><p class="crumb"><a href="/">Events</a> / <a href="{base}">{name}</a> /</p><h1>Live board</h1></div>
<div id="live" data-event="{id}" data-me="{me}" data-admin="{admin}" data-feed="{feed}" data-layout="{base}/layout" data-build="{v}"{fixture}><p class="muted">Loading the live board.</p><noscript><p class="flash err">The live board needs JavaScript.</p></noscript></div>
<script src="/static/vendor/gridstack/gridstack-all.js?v={v}" defer></script><script src="/static/unit-grid.js?v={v}" defer></script><script src="/static/cic-live.js?v={v}" defer></script><script src="/static/cic-feed.js?v={v}" defer></script>{mock}<script src="/static/dashboard.js?v={v}" defer></script>"#,
        name = esc(&e.name),
        id = esc(&e.id),
        me = esc(&v.me.id),
        admin = u8::from(v.me.admin),
        v = build_id(),
    )
}

fn sign_up_panel(v: &EventView) -> String {
    let e = v.event;
    if e.always_on {
        return format!(
            r#"<section class="panel narrow"><h2>Join</h2><form method="post" action="{}" class="stack">{}<p class="muted small">You land in the Org unit and can leave at any time.</p><button class="btn primary">Join this event</button></form></section>"#,
            v.base(),
            hidden("signup"),
        );
    }
    let mut options = r#"<option value="">No unit yet (Unassigned)</option>"#.to_owned();
    for u in e.choosable() {
        let parent = u
            .parent
            .as_deref()
            .and_then(|p| e.unit(p))
            .map_or_else(String::new, |p| format!(", {}", esc(&p.name)));
        let _ = write!(
            options,
            r#"<option value="{}">{} ({}{parent})</option>"#,
            esc(&u.id),
            esc(&unit_name(e, u, v.users)),
            u.kind.label(),
        );
    }
    format!(
        r#"<section class="panel narrow"><h2>Sign up</h2><form method="post" action="{}" class="stack">{}<label>Your unit<select name="unit">{options}</select></label><p class="muted small">You choose a unit; roles are assigned by the admiral or your commander. You can choose later if you skip it now.</p><button class="btn primary">Sign up for this event</button></form></section>"#,
        v.base(),
        hidden("signup"),
    )
}

// Templates.

pub struct TemplatesView<'a> {
    pub templates: &'a TemplatesFile,
    pub users: &'a UsersFile,
    pub now_ms: i64,
    pub times: Times,
}

pub fn templates(v: &TemplatesView) -> String {
    let t = &v.times;
    let mut sorted: Vec<_> = v.templates.templates.iter().collect();
    sorted.sort_by_key(|t| t.name.to_ascii_lowercase());
    let mut rows = String::new();
    let mut options = String::new();
    for tp in &sorted {
        let id = esc(&tp.id);
        let keeps = if tp.keeps_members {
            format!("{} members kept", tp.plan.members.len())
        } else {
            "no members".to_owned()
        };
        let by = v
            .users
            .by_id(&tp.by)
            .map_or("a deleted admin", |u| u.username.as_str());
        let _ = write!(
            rows,
            r#"<tr><td><b>{name}</b><div class="muted small">{desc}</div></td><td>{hours} h {listed}</td><td>{units} units &middot; {keeps}</td><td class="muted small">{made} by {by}</td><td><details class="inline"><summary class="btn small">Rename</summary><form method="post" action="/templates" class="row">{rename}{tid}<input name="name" required maxlength="40" value="{name}" aria-label="New name"><button class="btn small">Save</button></form></details> <form method="post" action="/templates" class="inline">{delete}{tid}<button class="btn small danger">Delete</button></form></td></tr>"#,
            name = esc(&tp.name),
            desc = esc(&tp.description.chars().take(90).collect::<String>()),
            hours = tp.length_hours,
            listed = listed_badge(tp.listed),
            units = tp.plan.units.len(),
            made = t.when(tp.created_ms),
            by = esc(by),
            rename = hidden("rename"),
            delete = hidden("delete"),
            tid = hide("template", &tp.id),
        );
        let _ = write!(
            options,
            r#"<option value="{id}">{}</option>"#,
            esc(&tp.name)
        );
    }
    if rows.is_empty() {
        rows.push_str(r#"<tr><td colspan="5" class="empty">No templates yet. Open an event and press Save as template.</td></tr>"#);
    }
    let hour = v.now_ms - v.now_ms.rem_euclid(3_600_000);
    let create = if options.is_empty() {
        r#"<p class="muted small">Save an event as a template first.</p>"#.to_owned()
    } else {
        format!(
            r#"<form method="post" action="/templates" class="stack">{op}
<label>Template<select name="template">{options}</select></label>
<label><span>Starts {zone}</span>{start}</label>{form_zone}
<button class="btn primary">Create as draft</button></form>"#,
            op = hidden("create"),
            zone = t.zone_label(),
            start = t.input("start", Some(hour + 3_600_000), true),
            form_zone = t.form_zone(),
        )
    };
    format!(
        r#"<div class="pagehead"><h1>Templates</h1><p class="muted">Saved events to start new ones from. Codes and bans are never kept; members only when the template was saved with them.</p></div>
<div class="cols"><section class="panel grow"><h2>Templates <span class="count">{n}</span></h2><table class="list"><thead><tr><th>Template</th><th>Length</th><th>Keeps</th><th>Saved</th><th></th></tr></thead><tbody>{rows}</tbody></table></section>
<section class="panel side"><h2>New event from template</h2><p class="muted small">Choose a template and when it starts; everything else comes from the template.</p>{create}</section></div>"#,
        n = sorted.len(),
    )
}

// Accounts.

pub struct AccountsView<'a> {
    pub users: &'a UsersFile,
    pub events: &'a EventsFile,
    pub me: &'a User,
    pub signup_link: String,
    pub max_accounts: usize,
    pub now_ms: i64,
    pub times: Times,
    pub filter: &'a AccountFilter,
}

fn option(value: &str, label: &str, selected: bool) -> String {
    format!(
        r#"<option value="{value}"{}>{label}</option>"#,
        if selected { " selected" } else { "" }
    )
}

/// A filter's choice of any, yes or no.
fn yes_no_select(
    name: &str,
    label: &str,
    value: Option<bool>,
    yes: (&str, &str),
    no: (&str, &str),
) -> String {
    format!(
        r#"<label>{label}<select name="{name}">{}{}{}</select></label>"#,
        option("", "Any", value.is_none()),
        option(yes.0, yes.1, value == Some(true)),
        option(no.0, no.1, value == Some(false)),
    )
}

/// The search box and filters over the users table: a GET form, so it works without scripts.
fn account_filters(f: &AccountFilter, shown: usize, total: usize) -> String {
    let mut via = option("", "Any", f.via.is_none());
    for kind in ViaKind::ALL {
        via.push_str(&option(kind.key(), kind.label(), f.via == Some(kind)));
    }
    let clear = if f.is_empty() {
        String::new()
    } else {
        r#"<a class="btn ghost" href="/accounts">Clear</a>"#.to_owned()
    };
    format!(
        r#"<form method="get" action="/accounts" class="row wrap filters"><label class="grow">Search<input type="search" name="q" value="{q}" maxlength="64" placeholder="Username or handle"></label>{admin}{status}<label>Came in by<select name="via">{via}</select></label>{hardpoint}<button class="btn">Filter</button>{clear}</form>
<p class="muted small tally">{shown} of {total} accounts</p>"#,
        q = esc(&f.q),
        admin = yes_no_select(
            "admin",
            "Admin",
            f.admin,
            ("yes", "Admin"),
            ("no", "Not admin")
        ),
        status = yes_no_select(
            "status",
            "Status",
            f.revoked,
            ("revoked", "Revoked"),
            ("active", "Active")
        ),
        hardpoint = yes_no_select(
            "hardpoint",
            "Hardpoint",
            f.hardpoint,
            ("yes", "Connected"),
            ("no", "Not connected")
        ),
    )
}

pub fn accounts(v: &AccountsView) -> String {
    let t = &v.times;
    let mut rows = String::new();
    let mut users: Vec<&User> = v
        .users
        .users
        .iter()
        .filter(|u| v.filter.matches(u, v.now_ms))
        .collect();
    users.sort_by_key(|u| u.username.clone());
    let shown = users.len();
    let last_admin = v.users.live_admins() <= 1;
    for u in users {
        let me = u.id == v.me.id;
        let status = if u.revoked {
            r#"<span class="badge revoked">revoked</span>"#
        } else if u.hash.is_empty() {
            r#"<span class="badge draft">no password yet</span>"#
        } else {
            r#"<span class="badge active">active</span>"#
        };
        let reset_note = if u.reset_live(v.now_ms) {
            r#"<div class="muted small">one-time code live</div>"#
        } else {
            ""
        };
        let hardpoint = if u.binding_live(v.now_ms).is_some() {
            r#"<div class="muted small">Hardpoint connected</div>"#
        } else {
            ""
        };
        let admin = if u.admin {
            r#" <span class="badge listed">admin</span>"#
        } else {
            ""
        };
        let you = if me {
            r#" <span class="badge open">you</span>"#
        } else {
            ""
        };
        let id = hide("id", &u.id);
        let protected = u.admin && !u.revoked && last_admin;
        let mut actions = format!(
            r#"<form method="post" action="/accounts" class="inline">{}{id}<button class="btn small">Reset</button></form>"#,
            hidden("reset")
        );
        if !me && !protected {
            let (op, label) = if u.revoked {
                ("enable", "Enable")
            } else {
                ("revoke", "Revoke")
            };
            let _ = write!(
                actions,
                r#"<form method="post" action="/accounts" class="inline">{}{id}<button class="btn small ghost">{label}</button></form>"#,
                hidden(op)
            );
            let (op, label) = if u.admin {
                ("unadmin", "Remove admin")
            } else {
                ("admin", "Make admin")
            };
            let _ = write!(
                actions,
                r#"<form method="post" action="/accounts" class="inline">{}{id}<button class="btn small ghost">{label}</button></form>"#,
                hidden(op)
            );
            let _ = write!(
                actions,
                r#"<details class="inline"><summary class="btn small danger">Delete</summary><form method="post" action="/accounts" class="row">{}{id}<input name="password" type="password" autocomplete="current-password" required placeholder="Your password" aria-label="Your password to confirm"><button class="btn small danger">Delete account</button></form></details>"#,
                hidden("delete")
            );
        }
        let _ = write!(
            rows,
            r#"<tr><td><b>{name}</b>{admin}{you}<div class="muted small">{handle}</div></td><td>{status}{reset_note}{hardpoint}</td><td>{via}</td><td>{since}</td><td class="actions">{actions}</td></tr>"#,
            name = esc(&u.username),
            handle = esc(&u.handle),
            via = via_text(&u.via, v.users, v.events),
            since = t.when(u.created_ms),
        );
    }
    if rows.is_empty() {
        rows = r#"<tr><td colspan="5" class="empty">No accounts match.</td></tr>"#.to_owned();
    }
    format!(
        r#"<div class="pagehead"><h1>Accounts</h1><p class="muted">Every known user of this CIC: {n} of at most {max}. Reset stops their old password at once, ends their sessions and Hardpoint connection, and gives you a one-time code to pass on: for 10 minutes it signs that user in straight to choosing a new password. If it expires unused, reset again.</p></div>
<div class="cols"><section class="panel grow"><h2>Users</h2>{filters}<table class="list"><thead><tr><th>User</th><th>Status</th><th>Came in by</th><th>Since</th><th></th></tr></thead><tbody>{rows}</tbody></table></section>
<div class="side">{codes}
<section class="panel"><h2>Add a user</h2><form method="post" action="/accounts" class="stack">{add}
<label>Username<input name="username" required pattern="[A-Za-z0-9._\-]{{3,32}}" autocomplete="off"></label>
<label>Handle (optional)<input name="handle" maxlength="40" autocomplete="off"></label>
<label class="check"><input type="checkbox" name="admin" value="on"> Server admin</label>
<button class="btn primary">Add user</button><p class="muted small">You get a one-time code, valid 24 hours, for their first sign-in.</p></form></section></div></div>"#,
        n = v.users.users.len(),
        max = v.max_accounts,
        filters = account_filters(v.filter, shown, v.users.users.len()),
        codes = codes_panel(
            "CIC sign-up code",
            &format!(
                "One code for the whole CIC, safe to paste into your community's channel. New users sign up at <span class=\"mono\">{}</span>. Rotating or revoking stops new sign-ups only; nobody already known is affected.",
                esc(&v.signup_link)
            ),
            "/accounts",
            &v.users.cic_code,
            t
        ),
        add = hidden("add"),
    )
}

pub struct ServerView<'a> {
    pub server_name: &'a str,
    pub hostname: &'a str,
    pub port: u16,
    pub key: String,
    pub fingerprint: String,
    pub backup_dir: String,
}

pub fn server(v: &ServerView) -> String {
    format!(
        r#"<div class="pagehead"><h1>Server</h1><p class="muted">This relay, and backups.</p></div>
<div class="cols">
<section class="panel grow"><h2>Relay</h2><dl class="facts"><dt>Name</dt><dd>{name}</dd><dt>Host</dt><dd class="mono">{host}:{port}</dd><dt>Identity key</dt><dd class="mono wrap">{key}</dd><dt>Fingerprint</dt><dd class="mono">{fp}</dd></dl></section>
<section class="panel side"><h2>Backups</h2><p class="muted small">Writes a timestamped copy of every data file (accounts and events) to <span class="mono">{dir}</span>. The identity key is not included; keep a copy of it apart.</p><form method="post" action="/server">{backup}<button class="btn">Back up now</button></form></section>
</div>"#,
        name = esc(v.server_name),
        host = esc(v.hostname),
        port = v.port,
        key = esc(&v.key),
        fp = esc(&v.fingerprint),
        dir = esc(&v.backup_dir),
        backup = hidden("backup"),
    )
}

pub fn account(me: &User, last_admin: bool, now_ms: i64) -> String {
    let chosen = me.time.zone();
    let t = Times::of(&me.time);
    let mut zones = format!(
        r#"<option value="auto"{}>Auto (this browser's zone)</option>"#,
        if chosen.is_none() { " selected" } else { "" }
    );
    for name in tz::zone_names() {
        let selected = if chosen.as_ref().is_some_and(|z| tz::name(z) == name) {
            " selected"
        } else {
            ""
        };
        let _ = write!(zones, r#"<option value="{name}"{selected}>{name}</option>"#);
    }
    let clock = |style: ClockStyle, label: &str| {
        format!(
            r#"<label class="check"><input type="radio" name="clock" value="{}"{}> {label}</label>"#,
            style.attr(),
            if me.time.clock == style {
                " checked"
            } else {
                ""
            }
        )
    };
    let hardpoint = match me.binding_live(now_ms) {
        Some(b) => format!(
            r#"<p>Hardpoint connected, key <span class="mono">{}</span>, since {}. The binding ends {}.</p>"#,
            b.key.fingerprint(),
            t.when(b.bound_ms),
            t.when(b.expires_ms)
        ),
        None => match &me.hardpoint.connect {
            Some(c) if now_ms < c.expires_ms => format!(
                r#"<p>A connection code is waiting to be used; it expires {}.</p>"#,
                t.when(c.expires_ms)
            ),
            _ => r#"<p class="muted">Not connected. Nothing before the event needs Hardpoint.</p>"#
                .to_owned(),
        },
    };
    let unbind_disabled = if me.hardpoint == crate::users::Hardpoint::default() {
        " disabled"
    } else {
        ""
    };
    let delete = if last_admin {
        r#"<p class="muted small">You are the last admin, so this account cannot be deleted.</p>"#
            .to_owned()
    } else {
        format!(
            r#"<form method="post" action="/account" class="row">{}<input name="password" type="password" autocomplete="current-password" required placeholder="Your password" aria-label="Your password"><button class="btn danger">Delete my account</button></form>"#,
            hidden("delete")
        )
    };
    format!(
        r#"<div class="pagehead"><h1>Account</h1><p class="muted">Signed in as <b>{name}</b>.</p></div>
<div class="grid3">
<section class="panel"><h2>Profile</h2><form method="post" action="/account" class="stack">{op_handle}
<label>Handle on fleet cards<input name="handle" required maxlength="40" value="{handle}"></label>
<button class="btn primary">Save handle</button></form></section>
<section class="panel"><h2>Time display</h2><form method="post" action="/account" class="stack">{op_time}
<label>Time zone<select name="time_zone">{zones}</select></label>
<p class="muted small">This browser reports <b data-browser-zone>no zone (scripts are off)</b>. Times are stored in UTC; this only changes how you see and type them.</p>
<fieldset class="choice"><legend>Clock</legend>{h24}{h12}</fieldset>
<p class="muted small">Now: {now}</p>
<button class="btn primary">Save time display</button></form></section>
<section class="panel"><h2>Change password</h2><form method="post" action="/account" class="stack">{op_password}
<label>Current password<input name="current" type="password" autocomplete="current-password" required></label>
<label>New password<input name="password" type="password" autocomplete="new-password" required minlength="{MIN_PASSWORD}"></label>
<label>New password again<input name="confirm" type="password" autocomplete="new-password" required minlength="{MIN_PASSWORD}"></label>
<button class="btn primary">Change password</button><p class="muted small">Your other sessions are signed out.</p></form></section>
<section class="panel"><h2>Hardpoint</h2>{hardpoint}
<div class="row"><form method="post" action="/account" class="inline">{op_connect}<button class="btn primary">Make a connection code</button></form><form method="post" action="/account" class="inline">{op_unbind}<button class="btn ghost"{unbind_disabled}>Disconnect and unbind</button></form></div>
<p class="muted small">On event day a connection code links one Hardpoint to this account for 12 hours. It is shown once; a new one cancels the old. If you are in several open events, Hardpoint asks which one.</p></section>
<section class="panel"><h2>Sessions</h2><p class="muted small">Signs out every browser signed in to this account, this one too.</p><form method="post" action="/account">{op_everywhere}<button class="btn">Sign out everywhere</button></form></section>
<section class="panel danger-zone"><h2>Delete account</h2><p class="muted small">Removes you from every event, with your roles there, and deletes the account.</p>{delete}</section>
</div>"#,
        name = esc(&me.username),
        handle = esc(&me.handle),
        op_handle = hidden("handle"),
        op_time = hidden("time"),
        op_password = hidden("password"),
        op_unbind = hidden("unbind"),
        op_connect = hidden("connect"),
        op_everywhere = hidden("everywhere"),
        h24 = clock(ClockStyle::H24, "24 hour (16:35)"),
        h12 = clock(ClockStyle::H12, "12 hour (4:35 pm)"),
        now = t.when(now_ms),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_fall_back_to_utc_or_the_chosen_zone() {
        // 2026-11-22T20:30:00Z
        let ms = 1_795_379_400_000;
        let auto = Times::default();
        assert_eq!(
            auto.when(ms),
            r#"<time datetime="2026-11-22T20:30:00Z">22 Nov 2026, 20:30 UTC</time>"#
        );
        let denver = Times {
            zone: Some(tz::parse_zone("America/Denver").unwrap()),
            clock: ClockStyle::H12,
        };
        assert_eq!(
            denver.when(ms),
            r#"<time datetime="2026-11-22T20:30:00Z">22 Nov 2026, 1:30 pm MST</time>"#
        );
    }

    #[test]
    fn inputs_are_in_the_zone_used_to_read_them() {
        let ms = 1_795_379_400_000;
        let auto = Times::default();
        assert_eq!(
            auto.input("start", Some(ms), true),
            r#"<input name="start" type="datetime-local" required value="2026-11-22T20:30" data-utc="2026-11-22T20:30:00Z">"#
        );
        assert!(auto.zone_label().contains("(UTC)"));
        assert!(auto.form_zone().contains(r#"name="tz""#));
        let denver = Times {
            zone: Some(tz::parse_zone("America/Denver").unwrap()),
            clock: ClockStyle::H24,
        };
        assert_eq!(
            denver.input("start", Some(ms), false),
            r#"<input name="start" type="datetime-local" value="2026-11-22T13:30">"#
        );
        assert!(denver.zone_label().contains("(America/Denver)"));
        assert_eq!(denver.form_zone(), "");
    }

    #[test]
    fn the_page_carries_the_viewers_choice() {
        let shell = |times| Shell {
            title: "T",
            user: None,
            active: "",
            flash: None,
            times,
        };
        assert!(page(&shell(Times::default()), "").contains(r#"data-tz="auto" data-clock="24""#));
        let denver = Times {
            zone: Some(tz::parse_zone("America/Denver").unwrap()),
            clock: ClockStyle::H12,
        };
        assert!(page(&shell(denver), "").contains(r#"data-tz="America/Denver" data-clock="12""#));
    }

    #[test]
    fn every_role_has_an_icon_and_its_label() {
        for r in Role::ALL {
            let icon = role_icon(r);
            assert!(
                icon.contains(&format!("<title>{}</title>", r.label())),
                "{icon}"
            );
            assert!(icon.contains(&format!("ri-{}", r.id())));
        }
    }

    #[test]
    fn escapes_markup() {
        assert_eq!(
            esc(r#"<a href="x">'&'</a>"#),
            "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;"
        );
    }
}
