//! Live page layouts: one per member per event, and one event default published by the admiral
//! or an admin. Kept in their own file, written only when a layout is saved or deleted, and
//! deleted with their event (the 7-day rule included) or their account. A layout holds object
//! ids, kinds, positions, binds (unit, member or ship ids) and short labels: never card data.

use std::io;

use serde::{Deserialize, Serialize};

use crate::clock::MINUTE_MS;
use crate::limit::Failures;
use crate::store::Store;

pub const LAYOUTS_FILE: &str = "layouts.json";
pub const SCHEMA_VERSION: u32 = 1;
/// The layout format the Live page writes. Versions 1 (no nesting) and 2 (54 px rows, children
/// on 24 columns) are still read and upgraded.
pub const LAYOUT_SCHEMA: u32 = 3;
/// Columns on the board. A unit's own grid has as many columns as the unit is wide.
pub const COLUMNS: u32 = 24;
/// The square cell sizes in px a layout may use, and the one older layouts get.
pub const CELLS: [u32; 5] = [48, 64, 72, 80, 96];
pub const DEFAULT_CELL: u32 = 72;
/// Version 2's row height in px.
const V2_ROW_PX: u32 = 54;
/// Objects in a layout, counted at every level.
pub const MAX_OBJECTS: usize = 100;
/// How deep a unit with children may sit: board objects are depth 0, their children depth 1.
pub const MAX_CONTAINER_DEPTH: usize = 2;
/// How deep any object may sit.
pub const MAX_DEPTH: usize = 3;
pub const MAX_LABEL: usize = 40;
pub const MAX_BODY_BYTES: usize = 64 * 1024;
pub const MAX_Y: u32 = 999;
pub const MAX_H: u32 = 99;
/// Layout saves one account may make in [`SAVE_WINDOW_MS`].
pub const SAVES: usize = 30;
pub const SAVE_WINDOW_MS: i64 = MINUTE_MS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Header,
    Unit,
    Member,
    Ship,
    Rollup,
    Alerts,
    Unassigned,
    Timeline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Look {
    Cards,
    Condensed,
    Full,
    Compact,
}

/// How an object's own title sits. An object without it: a unit on the board centered, the rest
/// left. Older layouts said it once for every unit ([`Layout::titles`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Titles {
    Center,
    Left,
}

/// What an object of a kind may be bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Binds {
    Nothing,
    Unit,
    /// A unit, or nothing for the whole event.
    UnitOrEvent,
    Member,
    Ship,
}

impl Kind {
    fn binds(self) -> Binds {
        match self {
            Self::Header | Self::Unassigned | Self::Timeline => Binds::Nothing,
            Self::Unit => Binds::Unit,
            Self::Rollup | Self::Alerts => Binds::UnitOrEvent,
            Self::Member => Binds::Member,
            Self::Ship => Binds::Ship,
        }
    }

    fn looks(self) -> &'static [Look] {
        match self {
            Self::Unit => &[Look::Cards, Look::Condensed],
            Self::Member | Self::Ship => &[Look::Full, Look::Compact],
            _ => &[],
        }
    }

    /// Whether an object of this kind may sit inside a unit container, not only on the board.
    pub fn may_nest(self) -> bool {
        !matches!(self, Self::Header | Self::Unassigned | Self::Timeline)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Object {
    pub id: String,
    pub kind: Kind,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<Look>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// How this object's own title sits; never its children's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<Titles>,
    /// Objects on this unit's own grid; only a unit has them. None: the unit's default grid;
    /// empty: a grid emptied on purpose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<Object>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Layout {
    pub schema_version: u32,
    pub columns: u32,
    /// Square cells, this many px a side.
    #[serde(default = "default_cell")]
    pub cell: u32,
    #[serde(default)]
    pub rows: u32,
    /// Read from older layouts only: how every unit's title sat. [`Layout::upgrade`] moves it
    /// onto each unit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub titles: Option<Titles>,
    pub objects: Vec<Object>,
}

fn default_cell() -> u32 {
    DEFAULT_CELL
}

/// Rounds `n * num / den` half up, as the Live page's `Math.round` does.
fn scaled(n: u32, num: u32, den: u32) -> u32 {
    let n = u64::from(n) * u64::from(num) + u64::from(den / 2);
    u32::try_from(n / u64::from(den)).unwrap_or(u32::MAX)
}

/// Version 2 objects in version 3's terms: rows of 54 px in cells of 72, and children from their
/// unit's 24 columns to as many as the unit is wide (as unit-grid.js migrateLayout).
fn upgrade_objects(objects: &mut [Object], cols: u32) {
    for o in objects {
        o.y = scaled(o.y, V2_ROW_PX, DEFAULT_CELL);
        o.h = scaled(o.h, V2_ROW_PX, DEFAULT_CELL).max(1);
        if cols != COLUMNS {
            o.w = scaled(o.w, cols, COLUMNS).clamp(1, cols);
            o.x = scaled(o.x, cols, COLUMNS).min(cols - o.w);
        }
        let inner = o.w.clamp(1, COLUMNS);
        if let Some(children) = &mut o.children {
            upgrade_objects(children, inner);
        }
    }
}

/// A layout-wide title alignment as each unit's own, where the unit has none (as unit-grid.js
/// migrateTitles); other objects kept their titles left.
fn align_units(objects: &mut [Object], titles: Titles) {
    for o in objects {
        if o.kind == Kind::Unit && o.align.is_none() {
            o.align = Some(titles);
        }
        if let Some(children) = &mut o.children {
            align_units(children, titles);
        }
    }
}

/// 1 to 64 of `A-Z a-z 0-9 _ -`: object ids, and the ids binds name.
fn is_id(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl Layout {
    /// Brings an older layout up to [`LAYOUT_SCHEMA`]. A unit without children gets its default
    /// grid, as a version 2 auto list showed its child units. A layout-wide `titles` becomes each
    /// unit's own `align`.
    pub fn upgrade(&mut self) {
        if matches!(self.schema_version, 1 | 2) {
            upgrade_objects(&mut self.objects, COLUMNS);
            self.schema_version = LAYOUT_SCHEMA;
            self.cell = DEFAULT_CELL;
        }
        if let Some(titles) = self.titles.take() {
            align_units(&mut self.objects, titles);
        }
    }

    /// What is wrong with it, in plain words; empty when it may be saved.
    pub fn problems(&self) -> Vec<String> {
        let mut p = Vec::new();
        if self.schema_version != LAYOUT_SCHEMA {
            p.push(format!("schemaVersion must be {LAYOUT_SCHEMA}"));
        }
        if self.columns != COLUMNS {
            p.push(format!("columns must be {COLUMNS}"));
        }
        if !CELLS.contains(&self.cell) {
            p.push("cells are 48, 64, 72, 80 or 96 px".to_owned());
        }
        if self.rows > MAX_Y + MAX_H {
            p.push("too many rows".to_owned());
        }
        let mut walk = Walk::default();
        walk.check(&self.objects, 0, COLUMNS, &mut p);
        if walk.count > MAX_OBJECTS {
            p.push(format!(
                "at most {MAX_OBJECTS} objects, counting those inside units"
            ));
        }
        p.sort();
        p.dedup();
        p
    }
}

/// What [`Layout::problems`] carries across the levels of the tree.
#[derive(Default)]
struct Walk<'a> {
    ids: std::collections::BTreeSet<&'a str>,
    count: usize,
}

impl<'a> Walk<'a> {
    /// Checks `objects` on a grid `cols` wide, `depth` levels inside others.
    fn check(&mut self, objects: &'a [Object], depth: usize, cols: u32, p: &mut Vec<String>) {
        for o in objects {
            self.count += 1;
            self.check_one(o, depth, cols, p);
            let Some(children) = &o.children else {
                continue;
            };
            if o.kind != Kind::Unit {
                p.push("only a unit may hold other objects".to_owned());
            }
            if !children.is_empty() && depth > MAX_CONTAINER_DEPTH {
                p.push(format!(
                    "a unit holding objects may sit at most {MAX_CONTAINER_DEPTH} levels inside others"
                ));
            }
            self.check(children, depth + 1, o.w, p);
        }
    }

    fn check_one(&mut self, o: &'a Object, depth: usize, cols: u32, p: &mut Vec<String>) {
        if !is_id(&o.id) || !self.ids.insert(o.id.as_str()) {
            p.push("object ids must be unique and plain".to_owned());
        }
        if depth > MAX_DEPTH {
            p.push(format!(
                "objects may sit at most {MAX_DEPTH} levels inside others"
            ));
        }
        if depth > 0 && !o.kind.may_nest() {
            p.push(
                "a header, unassigned list or timeline goes on the board, not inside a unit"
                    .to_owned(),
            );
        }
        let fits = o.w >= 1 && o.x < cols && o.x.saturating_add(o.w) <= cols;
        if !fits || o.y > MAX_Y || !(1..=MAX_H).contains(&o.h) {
            p.push("an object is outside the grid".to_owned());
        }
        let bind_ok = match (o.kind.binds(), o.bind.as_deref()) {
            (_, None) => true,
            (Binds::Nothing, Some(_)) => false,
            (Binds::Unit | Binds::UnitOrEvent | Binds::Member, Some(b)) => is_id(b),
            (Binds::Ship, Some(b)) => b.strip_prefix("ship:").is_some_and(is_id),
        };
        if !bind_ok {
            p.push("binds are ids of the kind the object shows".to_owned());
        }
        if o.look.is_some_and(|l| !o.kind.looks().contains(&l)) {
            p.push("a look the object does not have".to_owned());
        }
        if let Some(label) = &o.label {
            let plain = !label
                .chars()
                .any(|c| c.is_control() || c == '<' || c == '>');
            if label.chars().count() > MAX_LABEL || !plain {
                p.push(format!(
                    "labels are plain text of up to {MAX_LABEL} characters"
                ));
            }
        }
    }
}

/// One saved layout: a member's own for an event, or the event default when `user` is `None`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Who saved it (the admiral or an admin, for a default).
    pub by: String,
    pub saved_ms: i64,
    pub layout: Layout,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutsFile {
    pub schema_version: u32,
    pub layouts: Vec<Saved>,
}

impl Default for LayoutsFile {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            layouts: Vec::new(),
        }
    }
}

impl LayoutsFile {
    /// `user`'s own layout for `event`, or the event default with `None`.
    pub fn get(&self, event: &str, user: Option<&str>) -> Option<&Layout> {
        self.layouts
            .iter()
            .find(|s| s.event == event && s.user.as_deref() == user)
            .map(|s| &s.layout)
    }

    /// Puts `layout` in the place [`LayoutsFile::get`] reads, or clears it; returns whether
    /// anything changed.
    pub fn set(
        &mut self,
        event: &str,
        user: Option<&str>,
        by: &str,
        layout: Option<Layout>,
        now_ms: i64,
    ) -> bool {
        let at = self
            .layouts
            .iter()
            .position(|s| s.event == event && s.user.as_deref() == user);
        match (at, layout) {
            (None, None) => false,
            (Some(i), None) => {
                self.layouts.remove(i);
                true
            }
            (Some(i), Some(layout)) if self.layouts[i].layout == layout => false,
            (at, Some(layout)) => {
                let saved = Saved {
                    event: event.to_owned(),
                    user: user.map(str::to_owned),
                    by: by.to_owned(),
                    saved_ms: now_ms,
                    layout,
                };
                match at {
                    Some(i) => self.layouts[i] = saved,
                    None => self.layouts.push(saved),
                }
                true
            }
        }
    }

    /// Keeps the layouts `keep` accepts by event and user; returns whether any went.
    pub fn retain(&mut self, keep: impl Fn(&str, Option<&str>) -> bool) -> bool {
        let before = self.layouts.len();
        self.layouts.retain(|s| keep(&s.event, s.user.as_deref()));
        self.layouts.len() != before
    }
}

/// The saved layouts, and how often each account saved lately.
#[derive(Debug)]
pub struct Layouts {
    pub file: LayoutsFile,
    saves: Failures,
}

impl Layouts {
    pub fn new(file: LayoutsFile) -> Self {
        Self {
            file,
            saves: Failures::new(SAVES, SAVE_WINDOW_MS),
        }
    }

    /// Counts a save by `user`; false once they saved [`SAVES`] times in the window.
    pub fn may_save(&mut self, user: &str, now_ms: i64) -> bool {
        if self.saves.blocked(user, now_ms) {
            return false;
        }
        self.saves.fail(user, now_ms);
        true
    }
}

/// Reads the saved layouts, upgrading older ones in memory; they are written upgraded on the
/// next save.
pub fn load(store: &Store) -> io::Result<Layouts> {
    let mut file: LayoutsFile = store.read(LAYOUTS_FILE)?.unwrap_or_default();
    for saved in &mut file.layouts {
        saved.layout.upgrade();
    }
    Ok(Layouts::new(file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn object(kind: Kind, bind: Option<&str>) -> Object {
        Object {
            id: "o1".to_owned(),
            kind,
            x: 0,
            y: 0,
            w: 4,
            h: 3,
            bind: bind.map(str::to_owned),
            look: None,
            label: None,
            align: None,
            children: None,
        }
    }

    fn layout(objects: Vec<Object>) -> Layout {
        Layout {
            schema_version: LAYOUT_SCHEMA,
            columns: COLUMNS,
            cell: DEFAULT_CELL,
            rows: 3,
            titles: None,
            objects,
        }
    }

    #[test]
    fn binds_follow_the_kind() {
        assert!(
            layout(vec![object(Kind::Unit, Some("u3"))])
                .problems()
                .is_empty()
        );
        assert!(
            layout(vec![object(Kind::Ship, Some("ship:u3"))])
                .problems()
                .is_empty()
        );
        assert!(
            layout(vec![object(Kind::Rollup, None)])
                .problems()
                .is_empty()
        );
        for bad in [
            object(Kind::Ship, Some("u3")),
            object(Kind::Unit, Some("ship:u3")),
            object(Kind::Header, Some("u3")),
            object(Kind::Member, Some("<b>")),
        ] {
            assert!(!layout(vec![bad.clone()]).problems().is_empty(), "{bad:?}");
        }
    }

    #[test]
    fn sizes_looks_labels_ids_and_cells_are_checked() {
        let mut o = object(Kind::Unit, Some("u1"));
        o.x = 22;
        assert!(
            !layout(vec![o]).problems().is_empty(),
            "past the last column"
        );
        let mut o = object(Kind::Rollup, None);
        o.look = Some(Look::Cards);
        assert!(
            !layout(vec![o]).problems().is_empty(),
            "a roll-up has no look"
        );
        let mut o = object(Kind::Unit, None);
        o.label = Some("x".repeat(MAX_LABEL + 1));
        assert!(!layout(vec![o]).problems().is_empty());
        let two = vec![object(Kind::Rollup, None), object(Kind::Alerts, None)];
        assert!(!layout(two).problems().is_empty(), "the same id twice");
        let many: Vec<Object> = (0..=MAX_OBJECTS)
            .map(|i| Object {
                id: format!("o{i}"),
                ..object(Kind::Timeline, None)
            })
            .collect();
        assert!(!layout(many).problems().is_empty());
        for cell in CELLS {
            let mut l = layout(vec![object(Kind::Timeline, None)]);
            l.cell = cell;
            assert!(l.problems().is_empty(), "{cell}");
        }
        let mut odd = layout(vec![object(Kind::Timeline, None)]);
        odd.cell = 70;
        refused(&odd, "cells are 48, 64, 72, 80 or 96 px");
        let read: Layout =
            serde_json::from_str(r#"{"schemaVersion":3,"columns":24,"objects":[]}"#).unwrap();
        assert_eq!(read.cell, DEFAULT_CELL, "no cell size reads as 72 px");
    }

    #[test]
    fn a_title_alignment_is_each_objects_own_center_or_left() {
        let read: Layout = serde_json::from_str(
            r#"{"schemaVersion":3,"columns":24,"objects":[{"id":"w","kind":"unit","x":0,"y":0,"w":24,"h":4,"bind":"w","align":"left","children":[{"id":"s","kind":"unit","x":0,"y":0,"w":12,"h":2,"bind":"s","align":"center"}]}]}"#,
        )
        .unwrap();
        let wing = &read.objects[0];
        assert_eq!(wing.align, Some(Titles::Left));
        assert_eq!(
            wing.children.as_ref().unwrap()[0].align,
            Some(Titles::Center),
            "a squadron keeps its own"
        );
        assert!(read.problems().is_empty());
        let json = serde_json::to_string(&read).unwrap();
        assert!(
            json.contains(r#""align":"left""#) && json.contains(r#""align":"center""#),
            "{json}"
        );
        assert!(
            !serde_json::to_string(&layout(vec![object(Kind::Unit, Some("u1"))]))
                .unwrap()
                .contains("align"),
            "unsaid stays unsaid"
        );
        assert!(
            serde_json::from_str::<Layout>(
                r#"{"schemaVersion":3,"columns":24,"objects":[{"id":"w","kind":"unit","x":0,"y":0,"w":4,"h":3,"align":"middle"}]}"#
            )
            .is_err(),
            "only center or left"
        );
    }

    #[test]
    fn a_layout_wide_titles_setting_moves_onto_each_unit_once() {
        let mut old: Layout = serde_json::from_str(
            r#"{"schemaVersion":3,"columns":24,"titles":"center","objects":[{"id":"w","kind":"unit","x":0,"y":0,"w":24,"h":4,"bind":"w","children":[{"id":"s","kind":"unit","x":0,"y":0,"w":12,"h":2,"bind":"s","align":"left"},{"id":"r","kind":"rollup","x":12,"y":0,"w":4,"h":2}]}]}"#,
        )
        .unwrap();
        assert!(old.problems().is_empty(), "the old field is still read");
        old.upgrade();
        assert_eq!(old.titles, None);
        let wing = &old.objects[0];
        let kids = wing.children.as_ref().unwrap();
        assert_eq!(
            (wing.align, kids[0].align, kids[1].align),
            (Some(Titles::Center), Some(Titles::Left), None),
            "units without their own take it; a unit's own stays; other objects stay left"
        );
        assert!(!serde_json::to_string(&old).unwrap().contains("titles"));
        assert!(
            serde_json::from_str::<Layout>(
                r#"{"schemaVersion":3,"columns":24,"titles":"middle","objects":[]}"#
            )
            .is_err(),
            "only center or left"
        );
    }

    fn named(id: &str, kind: Kind, bind: Option<&str>) -> Object {
        Object {
            id: id.to_owned(),
            ..object(kind, bind)
        }
    }

    fn container(id: &str, children: Vec<Object>) -> Object {
        Object {
            w: 24,
            children: Some(children),
            ..named(id, Kind::Unit, Some(id))
        }
    }

    /// A chain of containers `depth` deep under the board, holding `leaf` at the bottom.
    fn nested(depth: usize, leaf: Object) -> Layout {
        let tree = (0..depth)
            .rev()
            .fold(leaf, |inner, d| container(&format!("c{d}"), vec![inner]));
        layout(vec![tree])
    }

    fn refused(l: &Layout, message: &str) {
        let p = l.problems();
        assert!(p.iter().any(|m| m.contains(message)), "{message}: {p:?}");
    }

    fn kids(o: &mut Object) -> &mut Vec<Object> {
        o.children.as_mut().unwrap()
    }

    #[test]
    fn a_three_level_tree_is_accepted() {
        // The squadron is 12 wide, so its own grid is 12 columns.
        let ship = Object {
            x: 6,
            w: 6,
            look: Some(Look::Compact),
            ..named("ship-a", Kind::Ship, Some("ship:u9"))
        };
        let squadron = Object {
            w: 12,
            ..container("sq1", vec![ship, named("m1", Kind::Member, Some("u7"))])
        };
        let wing = container("wing", vec![squadron, named("al", Kind::Alerts, Some("w"))]);
        let l = layout(vec![named("hd", Kind::Header, None), wing]);
        assert_eq!(l.problems(), Vec::<String>::new());
        assert!(
            nested(MAX_DEPTH, named("leaf", Kind::Member, None))
                .problems()
                .is_empty()
        );
    }

    #[test]
    fn a_child_fits_its_units_own_width() {
        let child = Object {
            x: 8,
            w: 4,
            ..named("m", Kind::Member, None)
        };
        let fits = Object {
            w: 12,
            ..container("w", vec![child.clone()])
        };
        assert!(layout(vec![fits]).problems().is_empty());
        let narrow = Object {
            w: 10,
            ..container("w", vec![child])
        };
        refused(&layout(vec![narrow]), "outside the grid");
    }

    #[test]
    fn nesting_is_refused_where_it_does_not_belong() {
        let mut rollup = named("r", Kind::Rollup, None);
        rollup.children = Some(vec![named("m", Kind::Member, None)]);
        refused(&layout(vec![rollup]), "only a unit may hold");
        let mut empty = named("r", Kind::Rollup, None);
        empty.children = Some(Vec::new());
        refused(&layout(vec![empty]), "only a unit may hold");
        for kind in [Kind::Header, Kind::Unassigned, Kind::Timeline] {
            refused(
                &layout(vec![container("w", vec![named("x", kind, None)])]),
                "goes on the board",
            );
        }
        let deep_container = nested(MAX_CONTAINER_DEPTH + 1, container("c9", vec![]));
        assert!(
            deep_container.problems().is_empty(),
            "an empty grid holds nothing"
        );
        let deep_container = nested(
            MAX_CONTAINER_DEPTH + 1,
            container("c9", vec![named("m", Kind::Member, None)]),
        );
        refused(&deep_container, "a unit holding objects may sit at most 2");
        let mut deep_leaf = nested(MAX_DEPTH, container("c9", vec![]));
        let c9 = &mut kids(&mut kids(&mut kids(&mut deep_leaf.objects[0])[0])[0])[0];
        c9.children = Some(vec![named("m", Kind::Member, None)]);
        refused(&deep_leaf, "objects may sit at most 3");
    }

    #[test]
    fn ids_sizes_and_the_cap_count_every_level() {
        let twice = layout(vec![
            named("dup", Kind::Rollup, None),
            container("w", vec![named("dup", Kind::Member, None)]),
        ]);
        refused(&twice, "unique");
        // 59 on the board, a unit, and 40 inside it.
        let mut objects: Vec<Object> = (0..59)
            .map(|i| named(&format!("t{i}"), Kind::Rollup, None))
            .collect();
        objects.push(container(
            "w",
            (0..40)
                .map(|i| named(&format!("n{i}"), Kind::Member, None))
                .collect(),
        ));
        assert!(layout(objects.clone()).problems().is_empty(), "100 in all");
        kids(&mut objects[59]).push(named("n40", Kind::Member, None));
        refused(&layout(objects), "at most 100 objects");
        let tall = Object {
            h: MAX_H + 1,
            ..named("m", Kind::Member, None)
        };
        refused(
            &layout(vec![container("w", vec![tall])]),
            "outside the grid",
        );
        refused(
            &layout(vec![container(
                "w",
                vec![named("s", Kind::Ship, Some("u3"))],
            )]),
            "binds are ids",
        );
    }

    #[test]
    fn an_empty_grid_and_a_default_grid_round_trip_apart() {
        let empty = layout(vec![container("w", vec![])]);
        let json = serde_json::to_string(&empty).unwrap();
        assert!(json.contains(r#""children":[]"#), "{json}");
        assert_eq!(serde_json::from_str::<Layout>(&json).unwrap(), empty);
        let default = layout(vec![object(Kind::Unit, Some("u1"))]);
        let json = serde_json::to_string(&default).unwrap();
        assert!(!json.contains("children"), "{json}");
        assert!(json.contains(r#""cell":72"#), "{json}");
        assert_eq!(serde_json::from_str::<Layout>(&json).unwrap(), default);
    }

    #[test]
    fn versions_1_and_2_are_upgraded_and_unknown_versions_are_refused() {
        let mut old = layout(vec![Object {
            y: 5,
            h: 4,
            ..object(Kind::Unit, Some("u1"))
        }]);
        old.schema_version = 1;
        old.cell = 64;
        refused(&old, "schemaVersion must be 3");
        old.upgrade();
        assert_eq!((old.schema_version, old.cell), (3, DEFAULT_CELL));
        assert_eq!(
            (old.objects[0].y, old.objects[0].h),
            (4, 3),
            "54 px rows in 72 px cells"
        );
        assert!(old.problems().is_empty());
        let mut kept = layout(vec![object(Kind::Timeline, None)]);
        kept.cell = 80;
        kept.upgrade();
        assert_eq!(kept.cell, 80, "a version 3 layout keeps its cell size");
        let mut newer = old.clone();
        newer.schema_version = 4;
        newer.upgrade();
        refused(&newer, "schemaVersion must be 3");

        // A v2 wing 12 wide with its children on 24 columns: halved onto its own 12.
        let ship = Object {
            x: 12,
            w: 12,
            h: 1,
            ..named("s", Kind::Ship, Some("ship:u2"))
        };
        let member = Object {
            x: 23,
            w: 1,
            ..named("m", Kind::Member, None)
        };
        let mut v2 = layout(vec![Object {
            w: 12,
            ..container("w", vec![ship, member])
        }]);
        v2.schema_version = 2;
        v2.upgrade();
        let got: Vec<_> = v2.objects[0]
            .children
            .as_ref()
            .unwrap()
            .iter()
            .map(|o| (o.x, o.w, o.h))
            .collect();
        assert_eq!(got, vec![(6, 6, 1), (11, 1, 2)]);
        assert!(v2.problems().is_empty(), "{:?}", v2.problems());
        v2.upgrade();
        assert_eq!(v2.objects[0].children.as_ref().unwrap()[0].x, 6, "once");
    }

    /// A layouts.json the version 2 build wrote (a real one, ids renamed): an own layout and an
    /// event default with units bound, looks, a label-only roll-up and no children.
    #[test]
    fn a_layouts_file_from_the_v2_build_loads_upgraded_and_valid() {
        let dir = tempfile::tempdir().unwrap();
        fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/layouts-v2-saved.json"
            ),
            dir.path().join(LAYOUTS_FILE),
        )
        .unwrap();
        let loaded = load(&Store::open(dir.path()).unwrap()).unwrap();
        for user in [Some("a-test-0001"), None] {
            let l = loaded.file.get("e-test-0001", user).unwrap();
            assert_eq!((l.schema_version, l.cell), (LAYOUT_SCHEMA, DEFAULT_CELL));
            assert!(l.problems().is_empty(), "{:?}", l.problems());
            assert_eq!(l.objects.len(), 9);
            let unit = l.objects.iter().find(|o| o.id == "o6").unwrap();
            assert_eq!((unit.y, unit.h, unit.look), (2, 8, Some(Look::Condensed)));
            assert!(
                unit.children.is_none(),
                "the default grid is made when used"
            );
            let json = serde_json::to_string(l).unwrap();
            assert_eq!(serde_json::from_str::<Layout>(&json).unwrap(), *l);
        }
    }

    #[test]
    fn one_layout_per_user_per_event_and_one_default() {
        let mut f = LayoutsFile::default();
        let l = layout(vec![object(Kind::Timeline, None)]);
        assert!(f.set("e1", Some("a"), "a", Some(l.clone()), 1));
        assert!(!f.set("e1", Some("a"), "a", Some(l.clone()), 2));
        assert!(f.set("e1", None, "adm", Some(l.clone()), 3));
        let mut other = l.clone();
        other.rows = 9;
        assert!(f.set("e1", Some("a"), "a", Some(other.clone()), 4));
        assert_eq!(f.layouts.len(), 2);
        assert_eq!(f.get("e1", Some("a")), Some(&other));
        assert_eq!(f.get("e1", None), Some(&l));
        assert!(f.set("e1", Some("a"), "a", None, 5));
        assert!(f.get("e1", Some("a")).is_none());
        assert!(f.retain(|e, _| e != "e1"));
        assert!(f.layouts.is_empty());
    }
}
