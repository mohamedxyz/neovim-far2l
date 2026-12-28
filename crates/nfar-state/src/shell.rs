//! The `nf` function for each shell we know.

/// Bash and zsh read the same function.
const POSIX: &str = include_str!("shell/nf.sh");
const FISH: &str = include_str!("shell/nf.fish");
const POWERSHELL: &str = include_str!("shell/nf.ps1");

/// The function `nf` for `bash`, `zsh`, `fish` or `powershell`: it runs nfar
/// with `--cd-file FILE` and then goes to the folder named there. `None` for
/// a shell we don't know.
pub fn shell_init(shell: &str) -> Option<&'static str> {
    match shell {
        "bash" | "zsh" => Some(POSIX),
        "fish" => Some(FISH),
        "powershell" | "pwsh" => Some(POWERSHELL),
        _ => None,
    }
}
