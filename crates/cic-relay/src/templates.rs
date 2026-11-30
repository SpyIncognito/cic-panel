//! Event templates: an event's details and units saved under a name, to make new events from.
//! A template keeps members, seats, leads and the admiral only when its admin asked for that;
//! codes and bans are never kept. Pure data and rules, like [`crate::events`]; the caller saves.

use std::io;

use serde::{Deserialize, Serialize};

use crate::events::{Event, EventDetails, JoinVia, Plan};
use crate::store::Store;
use crate::token;

pub const TEMPLATES_FILE: &str = "templates.json";
pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_TEMPLATES: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Template {
    pub id: String,
    /// The template's name, which new events made from it take.
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub length_hours: u32,
    pub listed: bool,
    #[serde(default)]
    pub plan: Plan,
    /// Whether members, seats, leads and the admiral were kept.
    #[serde(default)]
    pub keeps_members: bool,
    pub created_ms: i64,
    pub by: String,
}

impl Template {
    /// The details of a new event from this template, starting at `start_ms`.
    pub fn details(&self, start_ms: i64) -> EventDetails {
        EventDetails {
            name: self.name.clone(),
            description: self.description.clone(),
            start_ms,
            length_hours: self.length_hours,
            listed: self.listed,
        }
    }

    /// The plan a new event takes, its kept members recorded as added by `by`.
    pub fn plan_for(&self, by: &str) -> Plan {
        let mut plan = self.plan.clone();
        for m in &mut plan.members {
            m.via = JoinVia::Added { by: by.to_owned() };
        }
        plan
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplatesFile {
    pub schema_version: u32,
    pub templates: Vec<Template>,
}

impl Default for TemplatesFile {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            templates: Vec::new(),
        }
    }
}

fn name_ok(name: &str) -> Result<String, String> {
    let name = name.trim();
    if fleet_proto::structure::is_name(name) {
        Ok(name.to_owned())
    } else {
        Err("A name must be 1 to 40 characters, without < or >.".to_owned())
    }
}

impl TemplatesFile {
    pub fn get(&self, id: &str) -> Option<&Template> {
        self.templates.iter().find(|t| t.id == id)
    }

    /// Saves `event` as a template named `name`, by the admin `by`.
    pub fn save(
        &mut self,
        event: &Event,
        name: &str,
        keep_members: bool,
        by: &str,
        now_ms: i64,
    ) -> Result<String, String> {
        let name = name_ok(name)?;
        if event.always_on {
            return Err("An always-on event cannot be saved as a template.".to_owned());
        }
        if self.templates.len() >= MAX_TEMPLATES {
            return Err(format!(
                "There are {MAX_TEMPLATES} templates already; delete one first."
            ));
        }
        let id = loop {
            let id =
                format!("t-{}", token::code(2).map_err(|e| e.to_string())?).to_ascii_lowercase();
            if self.get(&id).is_none() {
                break id;
            }
        };
        self.templates.push(Template {
            id: id.clone(),
            name,
            description: event.description.clone(),
            length_hours: event.length_hours,
            listed: event.listed,
            plan: event.plan(keep_members),
            keeps_members: keep_members,
            created_ms: now_ms,
            by: by.to_owned(),
        });
        Ok(id)
    }

    pub fn rename(&mut self, id: &str, name: &str) -> Result<String, String> {
        let name = name_ok(name)?;
        let t = self
            .templates
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or("No such template.")?;
        t.name = name;
        Ok("Template renamed.".to_owned())
    }

    pub fn delete(&mut self, id: &str) -> Result<String, String> {
        let before = self.templates.len();
        self.templates.retain(|t| t.id != id);
        if self.templates.len() == before {
            Err("No such template.".to_owned())
        } else {
            Ok("Template deleted.".to_owned())
        }
    }

    /// Takes a deleted account out of every template.
    pub fn drop_user(&mut self, user: &str) {
        for t in &mut self.templates {
            t.plan.drop_user(user);
        }
    }
}

/// Reads `templates.json`; none yet is an empty file.
pub fn load(store: &Store) -> io::Result<TemplatesFile> {
    Ok(store.read(TEMPLATES_FILE)?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{Actor, EventState, EventsFile, Seat, UnitKind};

    const ADMIN: Actor = Actor {
        user: "admin",
        admin: true,
    };

    fn event_with_people() -> (EventsFile, String) {
        let mut f = EventsFile::default();
        let id = f
            .create(
                &EventDetails {
                    name: "Op".to_owned(),
                    description: "Weekly".to_owned(),
                    start_ms: 0,
                    length_hours: 4,
                    listed: false,
                },
                0,
            )
            .unwrap();
        let ev = f.get_mut(&id).unwrap();
        ev.set_state(ADMIN, EventState::Open).unwrap();
        for u in ["adm", "cap", "p1"] {
            ev.add_member(ADMIN, u, 0).unwrap();
        }
        ev.set_admiral(ADMIN, Some("adm"), 0).unwrap();
        let fleet = ev.add_unit(ADMIN, UnitKind::Fleet, "Fleet", None).unwrap();
        let ship = ev
            .add_unit(ADMIN, UnitKind::Ship, "Polaris", Some(&fleet))
            .unwrap();
        let wing = ev.add_unit(ADMIN, UnitKind::Wing, "Wing", None).unwrap();
        let squadron = ev
            .add_unit(ADMIN, UnitKind::Squadron, "Red", Some(&wing))
            .unwrap();
        ev.set_lead(ADMIN, &ship, Some("cap"), "cap").unwrap();
        ev.seat(ADMIN, "p1", &squadron, Seat::Pilot, "p1").unwrap();
        ev.rotate_code(ADMIN, 0).unwrap();
        ev.remove(ADMIN, "x", true, 0).unwrap();
        (f, id)
    }

    #[test]
    fn a_template_keeps_units_and_people_only_when_asked() {
        let (mut f, id) = event_with_people();
        let ev = f.get(&id).unwrap().clone();
        let mut t = TemplatesFile::default();
        let bare = t.save(&ev, "Bare", false, "admin", 5).unwrap();
        let full = t.save(&ev, "Full", true, "admin", 5).unwrap();

        let bare = t.get(&bare).unwrap();
        assert!(bare.plan.members.is_empty());
        assert_eq!(bare.plan.admiral, None);
        assert!(bare.plan.units.iter().all(|u| u.lead.is_none()));
        // A squadron's ships go with their pilots.
        assert_eq!(bare.plan.units.len(), 4);
        assert_eq!((bare.length_hours, bare.listed), (4, false));

        let made = f
            .create_from(
                &bare.details(1000),
                &bare.plan_for("admin"),
                EventState::Draft,
                9,
            )
            .unwrap();
        let new = f.get(&made).unwrap();
        assert_eq!((new.name.as_str(), new.start_ms), ("Bare", 1000));
        assert!(new.code.generations.is_empty() && new.bans.is_empty());
        assert!(new.members.is_empty());

        let full = t.get(&full).unwrap().clone();
        assert_eq!(full.plan.admiral.as_deref(), Some("adm"));
        let made = f
            .create_from(
                &full.details(1000),
                &full.plan_for("admin"),
                EventState::Draft,
                9,
            )
            .unwrap();
        let new = f.get(&made).unwrap();
        assert_eq!(new.members.len(), 3);
        assert_eq!(new.admiral.as_deref(), Some("adm"));
        assert_eq!(new.member("p1").unwrap().seat, Some(Seat::Pilot));
        assert!(new.code.generations.is_empty() && new.bans.is_empty());
        assert!(new.members.iter().all(|m| m.via
            == JoinVia::Added {
                by: "admin".to_owned()
            }
            && m.joined_ms == 9));

        t.drop_user("adm");
        t.drop_user("cap");
        let full = t.templates.iter().find(|t| t.name == "Full").unwrap();
        assert_eq!(full.plan.admiral, None);
        assert_eq!(full.plan.members.len(), 1);
        assert!(
            full.plan
                .units
                .iter()
                .all(|u| u.lead.as_deref() != Some("cap"))
        );
    }

    #[test]
    fn templates_are_named_renamed_and_deleted() {
        let (f, id) = event_with_people();
        let ev = f.get(&id).unwrap();
        let mut t = TemplatesFile::default();
        assert!(t.save(ev, " ", false, "admin", 0).is_err());
        let tid = t.save(ev, "Weekly", false, "admin", 0).unwrap();
        assert!(t.rename(&tid, "<b>").is_err());
        t.rename(&tid, "Friday op").unwrap();
        assert_eq!(t.get(&tid).unwrap().name, "Friday op");
        t.delete(&tid).unwrap();
        assert!(t.delete(&tid).is_err());

        let mut always = EventsFile::default();
        let a = always
            .create_always_on(ADMIN, "Hangout", "", true, 0)
            .unwrap();
        assert!(
            t.save(always.get(&a).unwrap(), "x", false, "admin", 0)
                .is_err()
        );
    }

    #[test]
    fn a_missing_file_loads_empty_and_a_saved_one_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(load(&store).unwrap(), TemplatesFile::default());
        let (f, id) = event_with_people();
        let mut t = TemplatesFile::default();
        t.save(f.get(&id).unwrap(), "Weekly", true, "admin", 0)
            .unwrap();
        store.write(TEMPLATES_FILE, &t).unwrap();
        assert_eq!(load(&store).unwrap(), t);
    }
}
