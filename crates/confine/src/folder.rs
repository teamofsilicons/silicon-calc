//! A folder for one run. It is removed when nobody uses it any more, whatever the program did to it.

use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;

#[derive(Clone)]
pub struct Folder(Arc<Inner>);

struct Inner(Option<tempfile::TempDir>);

impl Folder {
    /// An empty folder among the scratch files (`/tmp`), which only this user can open.
    pub fn new() -> std::io::Result<Folder> {
        let dir = tempfile::Builder::new().prefix("confine-").rand_bytes(16).permissions(std::fs::Permissions::from_mode(0o700)).tempdir()?;
        Ok(Folder(Arc::new(Inner(Some(dir)))))
    }

    pub fn path(&self) -> &Path {
        self.0.0.as_ref().expect("the folder is there until it is dropped").path()
    }

    /// Puts a new file in, by a plain name (no folder, not hidden).
    pub fn write(&self, name: &str, bytes: &[u8]) -> std::io::Result<()> {
        let plain = !name.starts_with('.') && !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
        if !plain {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "that isn't a plain file name"));
        }
        std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(self.path().join(name))?.write_all(bytes)
    }

    /// Reads a file a program left here, after the program ended. Only a real file: a program may leave a
    /// link to something it could not read itself.
    pub fn read(&self, name: &str) -> std::io::Result<Vec<u8>> {
        let mut at = self.path().to_owned();
        let mut parts = Path::new(name).components().peekable();
        while let Some(part) = parts.next() {
            let std::path::Component::Normal(part) = part else {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "that isn't a file in the folder"));
            };
            at.push(part);
            let about = std::fs::symlink_metadata(&at)?;
            if if parts.peek().is_some() { !about.is_dir() } else { !about.is_file() } {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "that isn't a real file"));
            }
        }
        let mut bytes = vec![];
        std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(at)?.read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let Some(dir) = self.0.take() else { return };
        let path = dir.path().to_owned();
        if dir.close().is_err() {
            // The program may have shut a folder against everyone, itself included.
            open_up(&path);
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

fn open_up(top: &Path) {
    let mut folders = vec![top.to_owned()];
    while let Some(folder) = folders.pop() {
        let _ = std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700));
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        folders.extend(entries.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_files_are_read() {
        let folder = Folder::new().unwrap();
        let secret = Folder::new().unwrap();
        secret.write("secret", b"a secret").unwrap();
        folder.write("file", b"mine").unwrap();
        std::os::unix::fs::symlink(secret.path().join("secret"), folder.path().join("link")).unwrap();
        std::os::unix::fs::symlink(secret.path(), folder.path().join("linked")).unwrap();
        std::fs::create_dir(folder.path().join("media")).unwrap();
        std::fs::write(folder.path().join("media/a.png"), b"picture").unwrap();
        assert_eq!(folder.read("file").unwrap(), b"mine");
        assert_eq!(folder.read("media/a.png").unwrap(), b"picture");
        for refused in ["link", "linked/secret", "media", "../x", "/etc/passwd", "", "missing"] {
            assert!(folder.read(refused).is_err(), "{refused}");
        }
        for refused in ["../x", "a/b", ".hidden", "", "file"] {
            assert!(folder.write(refused, b"").is_err(), "{refused}");
        }
        let path = folder.path().to_owned();
        drop(folder);
        assert!(!path.exists());
    }
}
