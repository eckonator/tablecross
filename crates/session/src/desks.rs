//! Saved arrangements ("desks"): the arrangement stored under a name, to switch to when the
//! computers stand that way again (at the office, on the sofa, travelling).
//!
//! The list is shared like the arrangement: after every change it goes to all connected computers
//! that know it (0.4.89 on), and each one keeps the list with the highest `(desks_revision,
//! desks_editor)`. Switching to a saved desk is an ordinary change of the arrangement, so it reaches
//! older versions as well.
//!
//! Which saved desk is in use is not stored: it is the one that looks like the arrangement. A desk
//! is suggested when a computer is online that the arrangement leaves out and a saved desk has it.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

use tc_core::{Area, LayoutFile, SavedDesk};
use tc_net::Fingerprint;
use tc_protocol::{MAX_DESK_NAME, MAX_DESKS, MAX_MESSAGE_LEN, MAX_PLACEMENTS, Message};

use crate::layout_file::machine_id;

/// Positions closer than this count as the same when telling which desk is in use (thousands of
/// points: a screen measured anew may move the others a little).
const SAME_PLACE: f32 = 0.06;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeskError {
    /// The name is empty (after trimming).
    NoName,
    /// There are `MAX_DESKS` already.
    Full,
    /// No saved desk has this name.
    Unknown,
    /// Another saved desk has the new name.
    Taken,
}

impl std::fmt::Display for DeskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            DeskError::NoName => "the desk needs a name",
            DeskError::Full => "no more desks can be saved",
            DeskError::Unknown => "there is no desk of this name",
            DeskError::Taken => "another desk has this name",
        })
    }
}

/// The name as stored: trimmed and at most `MAX_DESK_NAME` bytes.
pub fn clean_name(name: &str) -> String {
    let mut name = name.trim().to_string();
    while name.len() > MAX_DESK_NAME {
        name.pop();
    }
    name
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn find<'a>(file: &'a LayoutFile, name: &str) -> Option<&'a SavedDesk> {
    file.desks.iter().find(|d| same_name(&d.name, name))
}

/// Saves the arrangement as `name`, replacing a saved desk of the same name. `canonical` turns an
/// entry of the file into a machine id; `known` gives display names of machine ids.
pub fn save(
    file: &mut LayoutFile,
    name: &str,
    canonical: impl Fn(&str) -> String,
    known: impl Fn(&str) -> Option<String>,
) -> Result<(), DeskError> {
    let name = clean_name(name);
    if name.is_empty() {
        return Err(DeskError::NoName);
    }
    let areas: Vec<Area> = file
        .effective_areas()
        .into_iter()
        .take(MAX_PLACEMENTS)
        .map(|a| Area {
            machine: canonical(&a.machine),
            ..a
        })
        .collect();
    let names: Vec<(String, String)> = areas
        .iter()
        .map(|a| a.machine.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter_map(|id| {
            let name = known(&id).or_else(|| file.names.get(&id).cloned())?;
            Some((id, name))
        })
        .collect();
    let desk = SavedDesk { name, areas, names };
    let full = file.desks.len() >= MAX_DESKS;
    match file.desks.iter_mut().find(|d| same_name(&d.name, &desk.name)) {
        Some(old) => *old = desk,
        None if full => return Err(DeskError::Full),
        None => file.desks.push(desk),
    }
    Ok(())
}

pub fn rename(file: &mut LayoutFile, from: &str, to: &str) -> Result<(), DeskError> {
    let to = clean_name(to);
    if to.is_empty() {
        return Err(DeskError::NoName);
    }
    if file
        .desks
        .iter()
        .any(|d| same_name(&d.name, &to) && !same_name(&d.name, from))
    {
        return Err(DeskError::Taken);
    }
    let desk = file
        .desks
        .iter_mut()
        .find(|d| same_name(&d.name, from))
        .ok_or(DeskError::Unknown)?;
    desk.name = to;
    Ok(())
}

pub fn remove(file: &mut LayoutFile, name: &str) -> Result<(), DeskError> {
    let before = file.desks.len();
    file.desks.retain(|d| !same_name(&d.name, name));
    if file.desks.len() == before {
        return Err(DeskError::Unknown);
    }
    Ok(())
}

/// Makes the saved desk `name` the arrangement (the caller marks it as changed and shares it).
pub fn apply(file: &mut LayoutFile, name: &str) -> Result<(), DeskError> {
    let desk = find(file, name).ok_or(DeskError::Unknown)?.clone();
    file.set_areas(desk.areas);
    for (id, name) in desk.names {
        file.names.entry(id).or_insert(name);
    }
    Ok(())
}

/// Marks the list of saved desks as changed here, so other computers take it over.
pub fn bump(file: &mut LayoutFile, me: &Fingerprint) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    file.desks_revision = now.max(file.desks_revision + 1);
    file.desks_editor = machine_id(me);
}

/// The saved desks for other computers; as many as fit into one message.
pub fn message(file: &LayoutFile) -> Message {
    let mut desks: Vec<SavedDesk> = file.desks.iter().take(MAX_DESKS).cloned().collect();
    loop {
        let message = Message::Desks {
            revision: file.desks_revision,
            editor: file.desks_editor.clone(),
            desks: desks.clone(),
        };
        if desks.is_empty() || tc_protocol::encode(&message).len() <= MAX_MESSAGE_LEN {
            return message;
        }
        desks.pop();
    }
}

/// Takes over the saved desks of another computer if its list is newer than ours.
pub fn adopt(file: &mut LayoutFile, revision: u64, editor: String, desks: Vec<SavedDesk>) -> bool {
    if (revision, editor.as_str()) <= (file.desks_revision, file.desks_editor.as_str()) {
        return false;
    }
    file.desks_revision = revision;
    file.desks_editor = editor;
    file.desks = desks;
    true
}

/// One area per machine (the first one counts), with machine ids from `canonical`.
fn by_machine(areas: &[Area], canonical: &impl Fn(&str) -> String) -> BTreeMap<String, (f32, f32)> {
    let mut placed = BTreeMap::new();
    for a in areas {
        placed.entry(canonical(&a.machine)).or_insert((a.x, a.y));
    }
    placed
}

/// Whether two arrangements put the same machines at the same places, wherever the whole desk
/// lies.
fn looks_alike(a: &[Area], b: &[Area], canonical: &impl Fn(&str) -> String) -> bool {
    let (a, b) = (by_machine(a, canonical), by_machine(b, canonical));
    if a.len() != b.len() || a.keys().ne(b.keys()) {
        return false;
    }
    let Some(((ax, ay), (bx, by))) = a.values().next().zip(b.values().next()) else {
        return true;
    };
    let (dx, dy) = (bx - ax, by - ay);
    a.iter().all(|(id, (x, y))| {
        b.get(id)
            .is_some_and(|(x2, y2)| (x + dx - x2).abs() <= SAME_PLACE && (y + dy - y2).abs() <= SAME_PLACE)
    })
}

/// The saved desk that looks like the arrangement, if any.
pub fn current(file: &LayoutFile, canonical: impl Fn(&str) -> String) -> Option<&SavedDesk> {
    let areas = file.effective_areas();
    file.desks.iter().find(|d| looks_alike(&areas, &d.areas, &canonical))
}

/// How well an arrangement fits the computers that are online: how many of them it leaves out,
/// then how many it has that are offline (fewer is better).
fn fit(areas: &[Area], online: &BTreeSet<String>, canonical: &impl Fn(&str) -> String) -> (usize, usize) {
    let placed: BTreeSet<String> = by_machine(areas, canonical).into_keys().collect();
    (online.difference(&placed).count(), placed.difference(online).count())
}

/// A saved desk that fits the computers online (machine ids, this one included) better than the
/// arrangement: only when the arrangement leaves out a computer that is online, and only one
/// saved desk fits best.
pub fn suggestion<'a>(
    file: &'a LayoutFile,
    online: &BTreeSet<String>,
    canonical: impl Fn(&str) -> String,
) -> Option<&'a SavedDesk> {
    let now = fit(&file.effective_areas(), online, &canonical);
    if now.0 == 0 {
        return None;
    }
    let mut scored: Vec<((usize, usize), &SavedDesk)> = file
        .desks
        .iter()
        .map(|d| (fit(&d.areas, online, &canonical), d))
        .filter(|(score, _)| score.0 < now.0)
        .collect();
    scored.sort_by_key(|(score, _)| *score);
    match scored.as_slice() {
        [(_, desk)] => Some(*desk),
        [(best, desk), (second, _), ..] if best < second => Some(*desk),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(m: &str, x: f32, y: f32) -> Area {
        Area {
            machine: m.into(),
            x,
            y,
            w: 2.56,
            h: 1.44,
            measured: true,
        }
    }

    fn file(areas: Vec<Area>) -> LayoutFile {
        let mut file = LayoutFile::default();
        file.set_areas(areas);
        file
    }

    fn id(entry: &str) -> String {
        entry.to_lowercase()
    }

    fn online(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn save_rename_remove_and_apply() {
        let mut f = file(vec![area("m4", 0.0, 0.0), area("imac", 2.56, 0.0)]);
        f.names.insert("imac".into(), "iMac".into());
        save(&mut f, "  Office ", id, |_| None).unwrap();
        assert_eq!(f.desks[0].name, "Office");
        assert_eq!(f.desks[0].names, vec![("imac".to_string(), "iMac".to_string())]);
        assert_eq!(save(&mut f, "   ", id, |_| None), Err(DeskError::NoName));
        // Saving under the same name (any case) replaces it
        f.set_areas(vec![area("m4", 0.0, 0.0), area("imac", -2.56, 0.0)]);
        save(&mut f, "office", id, |_| None).unwrap();
        assert_eq!(f.desks.len(), 1);
        assert_eq!(f.desks[0].name, "office");
        assert_eq!(f.desks[0].areas[1].x, -2.56);
        save(&mut f, "Sofa", id, |_| None).unwrap();
        assert_eq!(rename(&mut f, "Sofa", "OFFICE"), Err(DeskError::Taken));
        assert_eq!(rename(&mut f, "Nowhere", "Couch"), Err(DeskError::Unknown));
        rename(&mut f, "sofa", "Couch").unwrap();
        assert_eq!(f.desks[1].name, "Couch");
        // Switching brings back the saved places
        f.set_areas(vec![area("m4", 0.0, 0.0)]);
        apply(&mut f, "Office").unwrap();
        assert_eq!(f.effective_areas().len(), 2);
        assert_eq!(current(&f, id).map(|d| d.name.as_str()), Some("office"));
        remove(&mut f, "couch").unwrap();
        assert_eq!(remove(&mut f, "couch"), Err(DeskError::Unknown));
        assert_eq!(f.desks.len(), 1);
    }

    #[test]
    fn the_list_is_bounded() {
        let mut f = file(vec![area("m4", 0.0, 0.0)]);
        for i in 0..MAX_DESKS {
            save(&mut f, &format!("Desk {i}"), id, |_| None).unwrap();
        }
        assert_eq!(save(&mut f, "One more", id, |_| None), Err(DeskError::Full));
        // Replacing still works when full
        save(&mut f, "Desk 0", id, |_| None).unwrap();
        assert_eq!(clean_name(&"ä".repeat(MAX_DESK_NAME)).len(), MAX_DESK_NAME);
    }

    #[test]
    fn the_newer_list_wins() {
        const ME: Fingerprint = Fingerprint([1; 32]);
        let mut mine = file(vec![area("m4", 0.0, 0.0)]);
        save(&mut mine, "Office", id, |_| None).unwrap();
        bump(&mut mine, &ME);
        let mut theirs = LayoutFile::default();
        let Message::Desks {
            revision,
            editor,
            desks,
        } = message(&mine)
        else {
            panic!("not desks")
        };
        assert!(adopt(&mut theirs, revision, editor.clone(), desks.clone()));
        assert_eq!(theirs.desks, mine.desks);
        assert!(!adopt(&mut theirs, revision, editor, desks));
        assert!(!adopt(&mut mine, 1, "z".into(), Vec::new()));
    }

    #[test]
    fn the_desk_in_use_is_found_wherever_the_desk_lies() {
        let mut f = file(vec![area("m4", 0.0, 0.0), area("imac", 2.56, 0.0)]);
        save(&mut f, "Office", id, |_| None).unwrap();
        // Moved as a whole and measured a little differently: still the same desk
        f.set_areas(vec![area("M4", 10.0, 5.0), area("imac", 12.6, 5.02)]);
        assert_eq!(current(&f, id).map(|d| d.name.as_str()), Some("Office"));
        f.set_areas(vec![area("m4", 0.0, 0.0), area("imac", 0.0, 1.44)]);
        assert!(current(&f, id).is_none());
        f.set_areas(vec![area("m4", 0.0, 0.0)]);
        assert!(current(&f, id).is_none());
    }

    #[test]
    fn a_desk_is_suggested_for_a_computer_left_out() {
        // Two MacBooks used in turn at the monitors, each with its own desk
        let mut f = file(vec![area("mbp", 0.0, 0.0), area("imac", 2.56, 0.0)]);
        save(&mut f, "With MBP", id, |_| None).unwrap();
        f.set_areas(vec![area("m4", 0.0, 0.0), area("imac", 2.56, 0.0)]);
        save(&mut f, "With M4", id, |_| None).unwrap();
        // The M4 desk is in use and the M4 is on: nothing to suggest
        assert!(suggestion(&f, &online(&["m4", "imac"]), id).is_none());
        // The MBP is on instead: its desk
        let s = suggestion(&f, &online(&["mbp", "imac"]), id).map(|d| d.name.as_str());
        assert_eq!(s, Some("With MBP"));
        // A computer no saved desk has: nothing
        assert!(suggestion(&f, &online(&["m4", "tv"]), id).is_none());
        // Both fit equally: no guess
        f.desks[1].areas.push(area("mbp", 0.0, 1.44));
        f.desks[0].areas.push(area("m4", 0.0, 1.44));
        f.set_areas(vec![area("imac", 0.0, 0.0)]);
        assert!(suggestion(&f, &online(&["mbp", "m4", "imac"]), id).is_none());
    }
}
