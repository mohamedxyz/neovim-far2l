//! The `ssh` program: finding it, starting it and making sense of its complaints.

use crate::sftp::target::Target;
use std::env;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};

/// We have no terminal to be asked on, want nothing but the file channel, and
/// want to notice a dead line. Host key checking is left as the user has it.
const OPTIONS: [&str; 10] = [
    "BatchMode=yes",
    "ConnectTimeout=10",
    "ServerAliveInterval=15",
    "ServerAliveCountMax=3",
    "ClearAllForwardings=yes",
    "ForwardAgent=no",
    "ForwardX11=no",
    "RequestTTY=no",
    "PermitLocalCommand=no",
    // A command set for the host would stand in the way of the subsystem.
    "RemoteCommand=none",
];

/// `NFAR_SSH` names a stand-in, for tests. Otherwise the `ssh` on the path,
/// passing over relative entries so that none lying in the current folder runs.
pub fn program() -> Option<PathBuf> {
    if let Some(program) = env::var_os("NFAR_SSH").filter(|p| !p.is_empty()) {
        return Some(program.into());
    }
    let name = if cfg!(windows) { "ssh.exe" } else { "ssh" };
    env::split_paths(&env::var_os("PATH")?)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(name))
        .find(|program| program.is_file())
}

pub fn spawn(program: &Path, target: &Target) -> io::Result<Child> {
    let mut command = Command::new(program);
    command.args(["-s", "-e", "none"]);
    for option in OPTIONS {
        command.args(["-o", option]);
    }
    if let Some(port) = target.port {
        command.arg("-p").arg(port.to_string());
    }
    command.args(["--", &target.destination, "sftp"]);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // Signals meant for what runs in our terminal are not for the connection.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
    }
    command.spawn()
}

/// What to tell the user, from the last of what `ssh` wrote and how it ended.
pub fn explain(target: &Target, complaint: &str, status: Option<ExitStatus>) -> String {
    let machine = &target.destination;
    let by_hand = format!("Run `{}` in the shell (Ctrl+O)", target.command());
    let says = |text: &str| complaint.contains(text);
    if says("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        format!("The key of {machine} has changed. {by_hand} to see what ssh says about it.")
    } else if says("Host key verification failed") {
        format!("ssh does not know {machine} yet. {by_hand} once and accept its key.")
    } else if says("Permission denied (") || says("Too many authentication failures") {
        format!(
            "{machine} did not let us in. A password cannot be asked for here: \
             use a key or an ssh agent. {by_hand} to check."
        )
    } else if says("Could not resolve hostname") {
        format!("There is no machine called {machine}.")
    } else if says("Connection refused") {
        format!("{machine} refused the connection.")
    } else if says("timed out") {
        format!("{machine} did not answer in time.")
    } else if says("No route to host") || says("Network is unreachable") {
        format!("{machine} cannot be reached from here.")
    } else if says("subsystem request failed") {
        format!("{machine} does not offer file transfer (SFTP).")
    } else if !complaint.is_empty() {
        format!("ssh: {complaint}")
    } else {
        match status {
            Some(status) => format!("ssh ended without a word ({status})."),
            None => "ssh closed the connection.".to_owned(),
        }
    }
}
