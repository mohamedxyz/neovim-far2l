//! Copying, moving and deleting where one side is not the local disk.

use crate::Vfs;
use nfar_core::{JobEvent, JobRequest};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;

pub fn start(_vfs: Vfs, _request: JobRequest, _events: Sender<JobEvent>, _cancel: Arc<AtomicBool>) {
}
