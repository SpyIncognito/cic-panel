//! Backups (plan section 6): one uniquely named, timestamped JSON file holding a copy of every
//! data file, written to the configured backup folder. Made on demand by `cic-relay backup`
//! (which an external cron job can call), later also by the portal's button. No built-in
//! schedule; backups are kept until an admin removes them. The identity key is not JSON data
//! and is not in a backup.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;

use crate::store::{Store, create_private, private_dir};

pub const BACKUP_SCHEMA: u32 = 1;
const PREFIX: &str = "cic-backup-";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Backup {
    schema_version: u32,
    created: String,
    server_name: String,
    files: BTreeMap<String, Value>,
}

/// UTC to the second in RFC 3339, such as `2026-11-22T20:30:00Z`.
pub fn rfc3339(at: SystemTime) -> String {
    let secs = at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Days since 1970-01-01 to a civil date (Howard Hinnant's days_from_civil, inverted).
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

/// `cic-backup-20261122T203000Z`: UTC to the second, with no characters a file system dislikes.
pub fn base_name(at: SystemTime) -> String {
    format!("{PREFIX}{}", rfc3339(at).replace(['-', ':'], ""))
}

/// Writes a backup of `store` into `backup_dir` and returns its path. Two backups in the same
/// second get `-2`, `-3`, ... so none is overwritten.
pub fn write_backup(
    store: &Store,
    server_name: &str,
    backup_dir: &Path,
    at: SystemTime,
) -> io::Result<PathBuf> {
    let mut files = BTreeMap::new();
    for name in store.files()? {
        if let Some(value) = store.read::<Value>(&name)? {
            files.insert(name, value);
        }
    }
    let backup = Backup {
        schema_version: BACKUP_SCHEMA,
        created: rfc3339(at),
        server_name: server_name.to_owned(),
        files,
    };
    let mut text = serde_json::to_vec_pretty(&backup)?;
    text.push(b'\n');

    private_dir(backup_dir)?;
    let base = base_name(at);
    for n in 1u32.. {
        let name = if n == 1 {
            format!("{base}.json")
        } else {
            format!("{base}-{n}.json")
        };
        let path = backup_dir.join(name);
        match create_private(&path) {
            Ok(mut file) => {
                file.write_all(&text)?;
                file.sync_all()?;
                return Ok(path);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!("backup names ran out")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    fn at() -> SystemTime {
        // 2026-11-22T20:30:05Z
        UNIX_EPOCH + Duration::from_secs(1_795_379_405)
    }

    #[test]
    fn utc_dates() {
        let at = |secs| UNIX_EPOCH + Duration::from_secs(secs);
        assert_eq!(rfc3339(at(0)), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(at(951_782_400)), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(at(4_107_542_399)), "2100-02-28T23:59:59Z");
        assert_eq!(rfc3339(at(1_795_379_405)), "2026-11-22T20:30:05Z");
    }

    #[test]
    fn names_are_timestamped() {
        assert_eq!(base_name(at()), "cic-backup-20261122T203005Z");
    }

    #[test]
    fn a_backup_copies_every_data_file_under_a_unique_name() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("data")).unwrap();
        store
            .write("server.json", &json!({ "name": "CIC" }))
            .unwrap();
        store.write("events.json", &json!([])).unwrap();
        let backups = dir.path().join("backups");

        let first = write_backup(&store, "CIC", &backups, at()).unwrap();
        let second = write_backup(&store, "CIC", &backups, at()).unwrap();
        let third = write_backup(&store, "CIC", &backups, at()).unwrap();
        let name = |p: &Path| p.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(name(&first), "cic-backup-20261122T203005Z.json");
        assert_eq!(name(&second), "cic-backup-20261122T203005Z-2.json");
        assert_eq!(name(&third), "cic-backup-20261122T203005Z-3.json");

        let later = write_backup(&store, "CIC", &backups, at() + Duration::from_secs(1)).unwrap();
        assert_eq!(name(&later), "cic-backup-20261122T203006Z.json");

        let copy: Value = serde_json::from_slice(&std::fs::read(&first).unwrap()).unwrap();
        assert_eq!(copy["schemaVersion"], 1);
        assert_eq!(copy["created"], "2026-11-22T20:30:05Z");
        assert_eq!(copy["files"]["server.json"]["name"], "CIC");
        assert_eq!(copy["files"]["events.json"], json!([]));
    }
}
