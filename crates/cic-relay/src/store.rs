//! The data folder: JSON files written atomically (a temporary file in the same folder, flushed,
//! then renamed over the old one), and the folder and its files kept user-only. Live cards are
//! never written here.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

/// A larger data file is not read.
pub const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

#[cfg(unix)]
pub(crate) fn private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
pub(crate) fn private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)
}

/// A new file only the owner can read and write. Fails if it exists.
pub(crate) fn create_private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Writes `bytes` to `path` so a reader sees the old file or the new one, never part of one.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    let mut tmp_name = name.to_owned();
    tmp_name.push(format!(".tmp-{}", std::process::id()));
    let tmp = dir.join(tmp_name);
    let _ = fs::remove_file(&tmp);
    let result = (|| {
        let mut file = create_private(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        // The rename is durable once the folder is synced.
        #[cfg(unix)]
        File::open(dir)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// Opens the data folder, creating it user-only.
    pub fn open(dir: &Path) -> io::Result<Self> {
        private_dir(dir)?;
        Ok(Self {
            dir: dir.to_owned(),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, name: &str) -> io::Result<PathBuf> {
        let ok = name.ends_with(".json")
            && name.len() > 5
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
            && !name.starts_with('.');
        if ok {
            Ok(self.dir.join(name))
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("not a data file name: {name}"),
            ))
        }
    }

    pub fn write<T: Serialize>(&self, name: &str, value: &T) -> io::Result<()> {
        let mut text = serde_json::to_vec_pretty(value)?;
        text.push(b'\n');
        write_atomic(&self.path(name)?, &text)
    }

    /// `None` when the file does not exist.
    pub fn read<T: DeserializeOwned>(&self, name: &str) -> io::Result<Option<T>> {
        let path = self.path(name)?;
        match fs::metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
            Ok(m) if m.len() > MAX_FILE_BYTES => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{name} is over {MAX_FILE_BYTES} bytes"),
                ));
            }
            Ok(_) => {}
        }
        let bytes = fs::read(&path)?;
        Ok(Some(serde_json::from_slice(&bytes)?))
    }

    pub fn exists(&self, name: &str) -> bool {
        self.path(name).is_ok_and(|p| p.exists())
    }

    /// Renames `name` to `name.migrated` (or `name.migrated-2`, ... when that is taken), keeping
    /// it beside the data without it being read or backed up again.
    pub fn archive(&self, name: &str) -> io::Result<PathBuf> {
        let from = self.path(name)?;
        let mut to = self.dir.join(format!("{name}.migrated"));
        let mut n = 2;
        while to.exists() {
            to = self.dir.join(format!("{name}.migrated-{n}"));
            n += 1;
        }
        fs::rename(&from, &to)?;
        #[cfg(unix)]
        File::open(&self.dir)?.sync_all()?;
        Ok(to)
    }

    /// The data files by name, sorted: every `.json` file in the folder.
    pub fn files(&self) -> io::Result<Vec<String>> {
        let mut names: Vec<String> = fs::read_dir(&self.dir)?
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| self.path(n).is_ok())
            .collect();
        names.sort();
        Ok(names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn writes_and_reads_json_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("data")).unwrap();
        assert_eq!(store.read::<Value>("server.json").unwrap(), None);
        store.write("server.json", &json!({ "a": 1 })).unwrap();
        store.write("server.json", &json!({ "a": 2 })).unwrap();
        assert_eq!(
            store.read::<Value>("server.json").unwrap(),
            Some(json!({ "a": 2 }))
        );
        // No temporary file is left behind.
        assert_eq!(store.files().unwrap(), ["server.json"]);
        assert_eq!(fs::read_dir(store.dir()).unwrap().count(), 1);
    }

    #[test]
    fn refuses_names_outside_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        for bad in ["../x.json", "x.txt", ".json", ".hidden.json", "a/b.json"] {
            assert!(store.write(bad, &1).is_err(), "{bad}");
        }
    }

    #[test]
    fn archived_files_are_kept_aside_and_not_listed() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store.write("events.json", &1).unwrap();
        assert!(store.exists("events.json"));
        let to = store.archive("events.json").unwrap();
        assert!(to.ends_with("events.json.migrated"));
        store.write("events.json", &2).unwrap();
        assert!(
            store
                .archive("events.json")
                .unwrap()
                .ends_with("events.json.migrated-2")
        );
        assert!(!store.exists("events.json"));
        assert!(store.files().unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn the_folder_and_files_are_user_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("data")).unwrap();
        store.write("server.json", &1).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(store.dir()), 0o700);
        assert_eq!(mode(&store.dir().join("server.json")), 0o600);
    }
}
