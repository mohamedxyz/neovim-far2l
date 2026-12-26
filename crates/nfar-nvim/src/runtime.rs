//! The compiled-in config, written to a cache dir named by its content.

use anyhow::{Context, Result, bail};
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

const FILES: [(&str, &str); 3] = [
    ("init.lua", include_str!("../runtime/init.lua")),
    ("far_keys.lua", include_str!("../runtime/far_keys.lua")),
    ("colors/far.lua", include_str!("../runtime/colors/far.lua")),
];

/// FNV-1a: stable across Rust versions, unlike the std hasher.
fn hash() -> u64 {
    FILES
        .iter()
        .flat_map(|(n, c)| n.bytes().chain([0]).chain(c.bytes()).chain([0]))
        .fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

fn cache_root(env: &dyn Fn(&str) -> Option<OsString>) -> PathBuf {
    let absolute = |name| env(name).map(PathBuf::from).filter(|p| p.is_absolute());
    if let Some(dir) = absolute("XDG_CACHE_HOME") {
        return dir.join("nfar");
    }
    match absolute("HOME") {
        Some(home) if cfg!(target_os = "macos") => home.join("Library/Caches/nfar"),
        Some(home) => home.join(".cache/nfar"),
        None => std::env::temp_dir().join(format!("nfar-{}", unsafe { libc::getuid() })),
    }
}

/// Create `dir` if needed and make sure it is ours alone: we run what is in it.
fn private_dir(dir: &Path) -> Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::getuid() } {
        bail!("{} is not a directory owned by you", dir.display());
    }
    if meta.mode() & 0o077 != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn write_atomic(path: &Path, content: &[u8]) -> Result<()> {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}.{seq}.tmp", std::process::id()));
    let _ = fs::remove_file(&tmp);
    let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    file.write_all(content)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

pub fn install(env: &dyn Fn(&str) -> Option<OsString>) -> Result<PathBuf> {
    let root = cache_root(env);
    let dir = root.join(format!("runtime-{:016x}", hash()));
    let context = || format!("cannot write the editor config to {}", dir.display());
    for d in [&root, &dir, &dir.join("colors")] {
        private_dir(d).with_context(context)?;
    }
    for (name, content) in FILES {
        let path = dir.join(name);
        if fs::read(&path).ok().as_deref() != Some(content.as_bytes()) {
            write_atomic(&path, content.as_bytes()).with_context(context)?;
        }
    }
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_privately_and_repairs_tampering() {
        let tmp = tempfile::tempdir().unwrap();
        let env = |k: &str| (k == "XDG_CACHE_HOME").then(|| tmp.path().into());
        let dir = install(&env).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        fs::write(dir.join("init.lua"), "os.exit()").unwrap();
        assert_eq!(install(&env).unwrap(), dir);
        assert_eq!(fs::read_to_string(dir.join("init.lua")).unwrap(), FILES[0].1);
    }
}
