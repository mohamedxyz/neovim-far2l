//! What to connect to, as the user writes it.

use crate::Place;
use anyhow::{Context, Result, bail};
use std::ffi::OsString;
use std::path::PathBuf;

/// What no user or host name holds, and a shell would act on: `ssh` settings
/// can put these names into commands.
const FORBIDDEN: &str = "\"'`$;&|<>(){}\\/*?!#";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// `host` or `user@host`, IPv6 without its brackets.
    pub destination: String,
    pub port: Option<u16>,
}

impl Target {
    pub fn parse(text: &str) -> Result<Target> {
        if text.chars().any(|c| c.is_whitespace() || c.is_control() || FORBIDDEN.contains(c)) {
            bail!("{text:?} is not a machine name");
        }
        let (user, rest) = match text.rsplit_once('@') {
            Some((user, rest)) => (Some(user), rest),
            None => (None, text),
        };
        let (host, port) = match rest.strip_prefix('[') {
            Some(bracketed) => {
                let (host, after) = bracketed.split_once(']').context("a `]` is missing")?;
                match after.strip_prefix(':') {
                    Some(port) => (host, Some(port)),
                    None if after.is_empty() => (host, None),
                    None => bail!("{text:?} has something after the `]`"),
                }
            }
            None => match rest.split_once(':') {
                Some((_, port)) if port.contains(':') => {
                    bail!("put an IPv6 address in brackets: [{rest}]")
                }
                Some((host, port)) => (host, Some(port)),
                None => (rest, None),
            },
        };
        // A leading `-` would be read by `ssh` as an option.
        let bad = |name: &str| name.is_empty() || name.starts_with('-');
        if bad(host) || user.is_some_and(bad) || matches!(host, "." | "..") {
            bail!("{text:?} is not a machine name");
        }
        let port = match port {
            Some(port) => {
                let number = port.parse().ok().filter(|&n| n > 0);
                Some(number.with_context(|| format!("{port:?} is not a port"))?)
            }
            None => None,
        };
        let destination = match user {
            Some(user) => format!("{user}@{host}"),
            None => host.to_owned(),
        };
        Ok(Target { destination, port })
    }

    /// What the user would type in a shell to connect by hand.
    pub fn command(&self) -> String {
        match self.port {
            Some(port) => format!("ssh -p {port} {}", self.destination),
            None => format!("ssh {}", self.destination),
        }
    }
}

/// `path` on `target` as a path that `Place::of` takes apart again.
pub fn address(target: &str, path: &[u8]) -> Result<PathBuf> {
    let mut text = OsString::from(format!("ssh://{target}"));
    text.push(os_string(path));
    let address = PathBuf::from(text);
    let expected = Place::Machine { target: target.to_owned(), path: path.to_vec() };
    if Place::of(&address) != expected {
        bail!("the folder's name on {target} cannot be written as a path here");
    }
    Ok(address)
}

#[cfg(unix)]
fn os_string(bytes: &[u8]) -> OsString {
    std::os::unix::ffi::OsStringExt::from_vec(bytes.to_vec())
}

/// Elsewhere only text can be a path; what isn't fails the check above.
#[cfg(not(unix))]
fn os_string(bytes: &[u8]) -> OsString {
    String::from_utf8_lossy(bytes).into_owned().into()
}
