use crate::keys::Keymap;
use anyhow::{Context, Result, bail};
use nfar_nvim::NvimConfig;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

const USAGE: &str = "\
nfar, a far2l-style file manager with Neovim inside

Usage: nfar [OPTIONS] [LEFT_DIR [RIGHT_DIR]]

Options:
      --nvim-config <WHAT>  bundled (default), user, or a path to an init file
      --nvim <PROGRAM>      Neovim to run (default: nvim)
      --far-keys            Far's F2/F7/F10 in the editor with your own config too
      --review              Start with a review of what has changed in LEFT_DIR
      --config <FILE>       Settings file (default: see below)
      --choose <FILE>       Pick files for another program: instead of opening
                            them, write their paths to FILE, each ending in a
                            NUL character, and quit
      --cd-file <FILE>      On quitting, write the folder of the active panel
                            to FILE
      --init <SHELL>        Print the function `nf` for bash, zsh, fish or
                            powershell: nfar, and then cd to where you were
  -h, --help
  -V, --version

Without folders, nfar opens the current one next to the last one of the right
panel. Started from your home folder, it brings back both panels.

Settings are read from ~/.config/nfar/config.toml, or on Windows from
%APPDATA%\\nfar\\config.toml.
";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct File {
    nvim: NvimSection,
    show_hidden: bool,
    /// Program that opens what is not text, instead of the desktop's choice.
    opener: Option<String>,
    keys: BTreeMap<String, String>,
    menu: Vec<MenuItem>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct NvimSection {
    config: Option<String>,
    program: Option<String>,
    far_keys: bool,
}

/// An entry of the F2 user menu.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MenuItem {
    pub title: String,
    /// Shell command. `{name}`, `{files}`, `{dir}`, `{other}` and `{root}` (the
    /// project's folder) are replaced with quoted paths.
    pub command: String,
}

/// The commands that a project brings along, for everyone who works on it.
pub const PROJECT_FILE: &str = ".nfar.toml";

pub struct ProjectMenu {
    pub file: PathBuf,
    /// The folder that `file` is in.
    pub root: PathBuf,
    pub content: Vec<u8>,
    pub items: Vec<MenuItem>,
}

impl ProjectMenu {
    /// The nearest one in `dir` or above it.
    pub fn find(dir: &Path) -> Result<Option<Self>> {
        for root in dir.ancestors() {
            let file = root.join(PROJECT_FILE);
            if !file.is_file() {
                continue;
            }
            let bad = || format!("in {}", file.display());
            let content = std::fs::read(&file).with_context(bad)?;
            let text = std::str::from_utf8(&content).with_context(bad)?;
            let menu: ProjectFile = toml::from_str(text).with_context(bad)?;
            return Ok(Some(ProjectMenu { root: root.into(), items: menu.menu, content, file }));
        }
        Ok(None)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectFile {
    menu: Vec<MenuItem>,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub nvim_program: PathBuf,
    pub nvim_config: NvimConfig,
    pub far_keys: bool,
    pub show_hidden: bool,
    pub opener: Option<PathBuf>,
    /// Write picked files here instead of opening them.
    pub choose: Option<PathBuf>,
    /// Write the last folder here on quitting.
    pub cd_file: Option<PathBuf>,
    /// What is remembered between runs.
    pub state_file: Option<PathBuf>,
    /// Start with a review of the changes in the first folder.
    pub review: bool,
    pub keys: Keymap,
    pub menu: Vec<MenuItem>,
    /// As asked for; the rest is up to what is remembered.
    pub dirs: [Option<PathBuf>; 2],
    pub cwd: PathBuf,
}

pub enum Start {
    Run(Box<Config>),
    Print(String),
}

pub fn load(args: impl Iterator<Item = OsString>) -> Result<Start> {
    let mut args = args;
    let (mut nvim_config, mut program, mut file, mut far_keys) = (None, None, None, false);
    let (mut choose, mut cd_file, mut review) = (None, None, false);
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut only_dirs = false;
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().with_context(|| format!("{name} needs a value"));
        match arg.to_str() {
            _ if only_dirs => dirs.push(arg.into()),
            Some("--") => only_dirs = true,
            Some("-h" | "--help") => return Ok(Start::Print(USAGE.into())),
            Some("-V" | "--version") => {
                return Ok(Start::Print(format!("nfar {}\n", env!("CARGO_PKG_VERSION"))));
            }
            Some("--nvim-config") => nvim_config = Some(value("--nvim-config")?),
            Some("--nvim") => program = Some(value("--nvim")?),
            Some("--config") => file = Some(PathBuf::from(value("--config")?)),
            Some("--choose") => choose = Some(PathBuf::from(value("--choose")?)),
            Some("--cd-file") => cd_file = Some(PathBuf::from(value("--cd-file")?)),
            Some("--init") => {
                let shell = value("--init")?;
                let script = shell.to_str().and_then(nfar_state::shell_init);
                return match script {
                    Some(script) => Ok(Start::Print(script.into())),
                    None => bail!("--init knows bash, zsh, fish and powershell"),
                };
            }
            Some("--far-keys") => far_keys = true,
            Some("--review") => review = true,
            Some(s) if s.starts_with('-') => bail!("unknown option {s} (try --help)"),
            _ => dirs.push(arg.into()),
        }
    }
    if dirs.len() > 2 {
        bail!("at most two directories (try --help)");
    }

    let settings = read_file(file.as_deref())?;
    let choice = nvim_config.or(settings.nvim.config.map(Into::into));
    let cwd = std::env::current_dir().context("the current directory is gone")?;
    let resolve = |p: Option<&PathBuf>| {
        let Some(dir) = p.map(|p| normalize(&cwd.join(p))) else { return Ok(None) };
        if dir.is_dir() { Ok(Some(dir)) } else { bail!("not a directory: {}", dir.display()) }
    };
    Ok(Start::Run(Box::new(Config {
        nvim_program: program
            .map(PathBuf::from)
            .or(settings.nvim.program.map(|p| expand_home(&p)))
            .unwrap_or_else(|| "nvim".into()),
        nvim_config: parse_nvim_config(choice.as_deref(), &cwd)?,
        far_keys: far_keys || settings.nvim.far_keys,
        show_hidden: settings.show_hidden,
        opener: settings.opener.map(|p| expand_home(&p)),
        choose: choose.map(|p| cwd.join(p)),
        cd_file: cd_file.map(|p| cwd.join(p)),
        state_file: state_dir().map(|d| d.join("nfar").join("state.json")),
        keys: Keymap::new(&settings.keys).context("bad [keys] in the settings")?,
        menu: settings.menu,
        review,
        dirs: [resolve(dirs.first())?, resolve(dirs.get(1))?],
        cwd,
    })))
}

fn parse_nvim_config(choice: Option<&OsStr>, cwd: &Path) -> Result<NvimConfig> {
    match choice.map(|c| (c, c.to_str())) {
        None | Some((_, Some("bundled"))) => Ok(NvimConfig::Bundled),
        Some((_, Some("user"))) => Ok(NvimConfig::User),
        Some((raw, text)) => {
            let path = cwd.join(text.map_or_else(|| raw.into(), expand_home));
            if !path.is_file() {
                bail!("Neovim config not found: {}", path.display());
            }
            Ok(NvimConfig::Path(path))
        }
    }
}

fn read_file(explicit: Option<&Path>) -> Result<File> {
    let default = config_dir().map(|d| d.join("nfar").join("config.toml"));
    let Some(path) = explicit.or(default.as_deref()) else { return Ok(File::default()) };
    match std::fs::read_to_string(path) {
        Ok(text) => {
            toml::from_str(&text).with_context(|| format!("bad settings in {}", path.display()))
        }
        Err(e) if explicit.is_none() && e.kind() == std::io::ErrorKind::NotFound => {
            Ok(File::default())
        }
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn config_dir() -> Option<PathBuf> {
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    var("XDG_CONFIG_HOME")
        .or_else(|| if cfg!(windows) { var("APPDATA") } else { home().map(|h| h.join(".config")) })
}

/// Not with the settings, which people share between machines.
fn state_dir() -> Option<PathBuf> {
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    var("XDG_STATE_HOME").or_else(|| {
        if cfg!(windows) { var("LOCALAPPDATA") } else { home().map(|h| h.join(".local/state")) }
    })
}

pub fn home() -> Option<PathBuf> {
    std::env::home_dir().filter(|p| !p.as_os_str().is_empty())
}

pub fn expand_home(text: &str) -> PathBuf {
    match (text.strip_prefix('~'), home()) {
        (Some(""), Some(home)) => home,
        (Some(rest), Some(home)) if rest.starts_with(std::path::is_separator) => {
            home.join(&rest[1..])
        }
        _ => text.into(),
    }
}

/// Resolve `.` and `..` by text, the way a shell's `cd` does, keeping symlinks.
pub fn normalize(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    let mut parts = path.components().peekable();
    // On another machine: `ssh://host` is one piece, and the top.
    if parts.next_if(|p| p.as_os_str() == "ssh:").is_some() {
        out = "ssh://".into();
        out.as_mut_os_string().push(parts.next().map_or("".as_ref(), Component::as_os_str));
    }
    let top = out.clone();
    for part in parts {
        match part {
            Component::CurDir => {}
            Component::ParentDir if out == top => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_file() {
        let f: File = toml::from_str(
            "show_hidden = true\n[nvim]\nconfig = \"user\"\nfar_keys = true\n[[menu]]\ntitle = \"T\"\ncommand = \"ls {files}\"",
        )
        .unwrap();
        assert!(f.show_hidden && f.nvim.far_keys && f.menu.len() == 1);
        assert!(toml::from_str::<File>("typo = 1").is_err());
    }

    #[test]
    fn nvim_choices() {
        let cwd = Path::new("/");
        assert_eq!(parse_nvim_config(None, cwd).unwrap(), NvimConfig::Bundled);
        assert_eq!(parse_nvim_config(Some("user".as_ref()), cwd).unwrap(), NvimConfig::User);
        assert!(parse_nvim_config(Some("/no/such.lua".as_ref()), cwd).is_err());
    }

    #[test]
    fn normalizing() {
        assert_eq!(normalize(Path::new("/a/./b/../c/")), Path::new("/a/c"));
        assert_eq!(normalize(Path::new("/../..")), Path::new("/"));
        let far = normalize(Path::new("ssh://me@host/a/../../b"));
        assert!(far.to_str().unwrap().starts_with("ssh://me@host") && far.ends_with("b"));
        assert_eq!(far.components().count(), 3);
        #[cfg(windows)]
        assert_eq!(normalize(Path::new(r"C:\a\..\..\b/c")), Path::new(r"C:\b\c"));
    }
}
