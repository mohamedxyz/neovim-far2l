//! Files on other machines, through the user's own `ssh`, speaking version 3
//! of SFTP to it over pipes.

mod conn;
mod remote;
mod ssh;
mod target;
mod wire;

use crate::files::Files;
use anyhow::{Context, Result, anyhow, bail};
use conn::Conn;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use target::Target;

/// No answer at all for this long, and the connection is taken for dead.
const SILENCE: Duration = Duration::from_secs(60);

/// Connections that are open, by target.
#[derive(Default)]
pub struct Machines {
    slots: Mutex<HashMap<String, Arc<Slot>>>,
    /// Instead of the `ssh` on the path, for tests.
    program: Option<PathBuf>,
    /// Instead of `SILENCE`, for tests.
    silence: Option<Duration>,
}

/// One target. Whoever holds `state` is connecting to it or looking.
#[derive(Default)]
struct Slot {
    state: Mutex<State>,
    /// How many attempts have ended.
    attempts: AtomicU64,
    strays: remote::Strays,
}

#[derive(Default)]
struct State {
    conn: Option<Arc<Conn>>,
    /// Why the last attempt failed.
    failure: Option<String>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Machines {
    /// The open connection, or a new one.
    pub fn connect(&self, target: &str) -> Result<Arc<dyn Files>> {
        Ok(Arc::new(remote::Remote(self.connection(target)?)))
    }

    /// The home folder on a machine, as `ssh://target/path`.
    pub fn home(&self, target: &str) -> Result<PathBuf> {
        let path = remote::real_path(&*self.connection(target)?, b".")
            .with_context(|| format!("cannot find the home folder on {target}"))?;
        target::address(target, &path)
    }

    /// A live connection, after putting right what an earlier one left wrong.
    fn connection(&self, name: &str) -> Result<Arc<Conn>> {
        let conn = self.pooled(name)?;
        remote::Remote(conn.clone()).put_back();
        Ok(conn)
    }

    fn pooled(&self, name: &str) -> Result<Arc<Conn>> {
        let target = Target::parse(name)?;
        // The map is let go of at once: a slow machine keeps only its own waiting.
        let slot = lock(&self.slots).entry(name.to_owned()).or_default().clone();
        let seen = slot.attempts.load(Ordering::SeqCst);
        let mut state = lock(&slot.state);
        if let Some(conn) = state.conn.as_ref().filter(|c| c.alive()) {
            return Ok(conn.clone());
        }
        // Those who waited for an attempt share how it ended.
        if let Some(failure) = &state.failure
            && slot.attempts.load(Ordering::SeqCst) != seen
        {
            bail!("{failure}");
        }
        state.conn = None;
        let opened = self.open(&target, slot.strays.clone());
        slot.attempts.fetch_add(1, Ordering::SeqCst);
        state.failure = opened.as_ref().err().map(|e| format!("{e:#}"));
        let conn = opened?;
        state.conn = Some(conn.clone());
        Ok(conn)
    }

    fn open(&self, target: &Target, strays: remote::Strays) -> Result<Arc<Conn>> {
        let program = match &self.program {
            Some(program) => program.clone(),
            None => ssh::program().ok_or_else(|| anyhow!("there is no ssh program on the path"))?,
        };
        let silence = self.silence.unwrap_or(SILENCE);
        let child = ssh::spawn(&program, target)
            .with_context(|| format!("cannot run {}", program.display()))?;
        let mut conn = Conn::open(child, target, silence)?;
        conn.strays = strays;
        Ok(Arc::new(conn))
    }
}

#[cfg(test)]
mod tests;
