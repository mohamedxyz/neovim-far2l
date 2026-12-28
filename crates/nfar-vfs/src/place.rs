//! Telling apart what a path leads to.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Local,
    Archive {
        file: PathBuf,
        /// Below the archive's root, with `/` between names and none at the start.
        inner: Vec<u8>,
    },
    Machine {
        /// What `ssh` is told to connect to.
        target: String,
        /// Absolute, with `/` between names.
        path: Vec<u8>,
    },
}

const SSH: &str = "ssh:";

impl Place {
    pub fn of(path: &Path) -> Place {
        let mut parts = path.components().map(|c| c.as_os_str());
        if parts.next().is_some_and(|first| first == SSH) {
            let target = parts.next().map(|t| t.to_string_lossy().into_owned());
            let path = join(parts.map(|p| p.as_encoded_bytes()));
            return Place::Machine {
                target: target.unwrap_or_default(),
                path: [b"/".as_slice(), &path].concat(),
            };
        }
        // Most paths exist, and are quick to tell from the rest.
        if path.is_dir() {
            return Place::Local;
        }
        for file in path.ancestors() {
            let named = file.file_name().is_some_and(crate::is_archive);
            if named && file.is_file() {
                let Ok(rest) = path.strip_prefix(file) else { break };
                let inner = join(rest.components().map(|c| c.as_os_str().as_encoded_bytes()));
                return Place::Archive { file: file.to_owned(), inner };
            }
        }
        Place::Local
    }
}

fn join<'a>(names: impl Iterator<Item = &'a [u8]>) -> Vec<u8> {
    names.collect::<Vec<_>>().join(&b'/')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machines() {
        let place = Place::of(Path::new("ssh://me@host:22/var/log"));
        let machine = Place::Machine { target: "me@host:22".into(), path: b"/var/log".to_vec() };
        assert_eq!(place, machine);
        let root = Place::Machine { target: "host".into(), path: b"/".to_vec() };
        assert_eq!(Place::of(Path::new("ssh://host")), root);
        assert_eq!(Place::of(&Path::new("ssh://host").join("a").join("..")), {
            let path = b"/a/..".to_vec();
            Place::Machine { target: "host".into(), path }
        });
    }

    #[test]
    fn archives_are_files_with_the_right_name() {
        let dir = tempfile::TempDir::new().unwrap();
        let zip = dir.path().join("x.zip");
        std::fs::create_dir(dir.path().join("y.zip")).unwrap();
        std::fs::write(&zip, "").unwrap();
        let inside = Place::Archive { file: zip.clone(), inner: b"a/b".to_vec() };
        assert_eq!(Place::of(&zip.join("a").join("b")), inside);
        assert_eq!(Place::of(&zip), Place::Archive { file: zip.clone(), inner: Vec::new() });
        assert_eq!(Place::of(&dir.path().join("y.zip").join("a")), Place::Local);
        assert_eq!(Place::of(&dir.path().join("none")), Place::Local);
    }
}
