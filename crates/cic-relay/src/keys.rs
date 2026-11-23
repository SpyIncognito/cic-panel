//! The server's long-lived identity key: made on first start, kept in the data folder
//! user-only, and pinned by every invite. Losing it breaks every invite, so keep a copy of
//! `identity.key` somewhere safe; it is not in the JSON backups.

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use fleet_proto::Identity;

pub const KEY_FILE: &str = "identity.key";

fn invalid(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.into())
}

/// The identity in `data_dir`, made there on first start. Also says whether it was just made.
pub fn load_or_create(data_dir: &Path) -> io::Result<(Identity, bool)> {
    let path = data_dir.join(KEY_FILE);
    match fs::File::open(&path) {
        Ok(file) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = file.metadata()?.permissions().mode();
                if mode & 0o077 != 0 {
                    tracing::warn!(
                        "{} is readable by others (mode {:o}); making it user-only",
                        path.display(),
                        mode & 0o777
                    );
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
                }
            }
            let mut text = String::new();
            file.take(256).read_to_string(&mut text)?;
            let seed = URL_SAFE_NO_PAD
                .decode(text.trim())
                .map_err(|_| invalid(format!("{} is not a key", path.display())))?;
            let seed: [u8; 32] = seed
                .try_into()
                .map_err(|_| invalid(format!("{} is not a key", path.display())))?;
            Ok((Identity::from_seed(seed), false))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            crate::store::private_dir(data_dir)?;
            let identity = Identity::generate().map_err(|e| io::Error::other(e.to_string()))?;
            let mut file = crate::store::create_private(&path)?;
            writeln!(file, "{}", URL_SAFE_NO_PAD.encode(identity.seed()))?;
            file.sync_all()?;
            Ok((identity, true))
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_is_made_once_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let (first, made) = load_or_create(&data).unwrap();
        assert!(made);
        let (again, made) = load_or_create(&data).unwrap();
        assert!(!made);
        assert_eq!(first.public(), again.public());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(data.join(KEY_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn a_damaged_key_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(KEY_FILE), "not a key\n").unwrap();
        assert!(load_or_create(dir.path()).is_err());
    }
}
