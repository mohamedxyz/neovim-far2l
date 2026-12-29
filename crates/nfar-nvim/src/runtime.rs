//! The plugin at the root of the repository and our config for it, compiled in and
//! written to a cache dir named by its content.

use crate::sys;
use anyhow::{Context, Result};
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

const FILES: [(&str, &str); 7] = [
    ("init.lua", include_str!("../runtime/init.lua")),
    ("lua/nfar/init.lua", include_str!("../../../lua/nfar/init.lua")),
    ("lua/nfar/complete.lua", include_str!("../../../lua/nfar/complete.lua")),
    ("lua/nfar/windows.lua", include_str!("../../../lua/nfar/windows.lua")),
    ("lua/nfar/keys.lua", include_str!("../../../lua/nfar/keys.lua")),
    ("compare.lua", include_str!("../runtime/compare.lua")),
    ("colors/far.lua", include_str!("../../../colors/far.lua")),
];

/// FNV-1a: stable across Rust versions, unlike the std hasher.
fn hash() -> u64 {
    FILES
        .iter()
        .flat_map(|(n, c)| n.bytes().chain([0]).chain(c.bytes()).chain([0]))
        .fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

fn write_atomic(path: &Path, content: &[u8]) -> Result<()> {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}.{seq}.tmp", std::process::id()));
    let _ = fs::remove_file(&tmp);
    sys::new_private_file(&tmp)?.write_all(content)?;
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        // Windows refuses while the target is open; another instance may have
        // just written the same thing.
        if fs::read(path).ok().as_deref() != Some(content) {
            return Err(error.into());
        }
    }
    Ok(())
}

pub fn install(env: &dyn Fn(&str) -> Option<OsString>) -> Result<PathBuf> {
    let root = sys::cache_root(env);
    let dir = root.join(format!("runtime-{:016x}", hash()));
    let context = || format!("cannot write the editor config to {}", dir.display());
    for d in [&root, &dir, &dir.join("colors"), &dir.join("lua"), &dir.join("lua/nfar")] {
        sys::private_dir(d).with_context(context)?;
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
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        }
        fs::write(dir.join("init.lua"), "os.exit()").unwrap();
        assert_eq!(install(&env).unwrap(), dir);
        assert_eq!(fs::read_to_string(dir.join("init.lua")).unwrap(), FILES[0].1);
    }
}
