//! The `nf` function, run by the real shells against a stand-in for nfar.

use nfar_state::shell_init;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A folder with a fake `nfar` on the path, somewhere to start and a place for
/// temporary files.
struct Stage {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Stage {
    fn new(shell: &str) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        // The shells report real paths, which the temp folder's may not be.
        let root = if cfg!(windows) {
            dir.path().to_path_buf()
        } else {
            dir.path().canonicalize().unwrap()
        };
        for sub in ["bin", "start", "tmp"] {
            fs::create_dir(root.join(sub)).unwrap();
        }
        fs::write(root.join("init"), shell_init(shell).unwrap()).unwrap();
        let stage = Stage { _dir: dir, root };
        stage.install_fake();
        stage
    }

    /// The fake writes the file `$FAKE_DEST` holds as its `--cd-file`.
    #[cfg(unix)]
    fn install_fake(&self) {
        use std::os::unix::fs::PermissionsExt;
        let fake = self.root.join("bin/nfar");
        fs::write(
            &fake,
            "#!/bin/sh\n\
             if [ \"$1\" = --init ]; then exec cat \"$FAKE_INIT\"; fi\n\
             printf '%s|' \"$@\" > \"$FAKE_ARGS\"\n\
             [ \"$1\" = --cd-file ] && cat \"$FAKE_DEST\" > \"$2\"\n\
             exit \"$FAKE_RC\"\n",
        )
        .unwrap();
        fs::set_permissions(fake, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(windows)]
    fn install_fake(&self) {
        fs::write(
            self.root.join("bin/nfar.cmd"),
            "@echo off\r\n\
             echo %* > \"%FAKE_ARGS%\"\r\n\
             copy /y \"%FAKE_DEST%\" \"%~2\" >nul\r\n\
             exit /b %FAKE_RC%\r\n",
        )
        .unwrap();
    }

    /// Run `script` with nfar set to name `dest` and to exit with `code`.
    fn run(&self, mut shell: Command, script: &str, dest: &OsStr, code: i32) -> Outcome {
        let root = &self.root;
        fs::write(root.join("dest"), dest.as_encoded_bytes()).unwrap();
        fs::write(root.join("script.ps1"), script).unwrap();
        let _ = fs::remove_file(root.join("out"));
        let mut path = OsString::from(root.join("bin"));
        path.push(if cfg!(windows) { ";" } else { ":" });
        path.push(env::var_os("PATH").unwrap_or_default());
        let output = shell
            .current_dir(root.join("start"))
            .env("PATH", path)
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("TMPDIR", root.join("tmp"))
            .env("TMP", root.join("tmp"))
            .env("TEMP", root.join("tmp"))
            .env("FAKE_INIT", root.join("init"))
            .env("FAKE_ARGS", root.join("args"))
            .env("FAKE_DEST", root.join("dest"))
            .env("FAKE_RC", code.to_string())
            .env("OUT", root.join("out"))
            .output()
            .unwrap();
        let out = fs::read(root.join("out")).unwrap_or_else(|e| panic!("{e}: {output:?}"));
        let split = out.iter().position(|&b| b == b'|').expect("status|folder");
        let left: Vec<_> = fs::read_dir(root.join("tmp"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            // PowerShell leaves files of its own there.
            .filter(|n| n.to_string_lossy().starts_with("nf."))
            .collect();
        assert!(left.is_empty(), "temp files left: {left:?}");
        Outcome {
            status: String::from_utf8_lossy(&out[..split]).into_owned(),
            folder: out[split + 1..].to_vec(),
        }
    }

    fn folder(&self, name: &OsStr) -> PathBuf {
        let dir = self.root.join(name);
        fs::create_dir(&dir).unwrap();
        dir
    }

    fn args(&self) -> String {
        fs::read_to_string(self.root.join("args")).unwrap()
    }

    fn start(&self) -> PathBuf {
        self.root.join("start")
    }
}

struct Outcome {
    status: String,
    folder: Vec<u8>,
}

/// Whether to test `shell`; on CI those in `required` have to be there.
fn installed(shell: &str, required: bool) -> bool {
    let probe = if shell == "powershell" {
        Command::new(shell).args(["-NoProfile", "-Command", "exit 0"]).output()
    } else {
        Command::new(shell).arg("--version").output()
    };
    let found = probe.is_ok_and(|o| o.status.success());
    assert!(found || !required, "{shell} is not installed");
    found
}

#[cfg(unix)]
fn on_ci_linux() -> bool {
    cfg!(target_os = "linux") && env::var_os("GITHUB_ACTIONS").is_some()
}

#[cfg(unix)]
mod posix {
    use super::*;
    use std::os::unix::ffi::OsStrExt;

    fn bytes(path: &Path) -> &[u8] {
        path.as_os_str().as_bytes()
    }

    fn names() -> Vec<&'static OsStr> {
        let mut names: Vec<&[u8]> = vec![
            b"plain",
            b"two words",
            b"qu'ote\"s",
            b"$HOME `id` $(id)",
            b"-dash",
            b"-",
            b"glob*?[a]{b,c}",
            b"back\\slash\\n",
            b"new\nline",
            b"ends in newlines\n\n",
            "ünï 漢".as_bytes(),
        ];
        // Mac disks take only names that are text.
        if !cfg!(target_os = "macos") {
            names.push(b"not \xff\xfe text");
        }
        names.into_iter().map(OsStr::from_bytes).collect()
    }

    /// How one shell is started, and the script that calls `nf` and reports.
    struct Shell {
        name: &'static str,
        flags: &'static [&'static str],
        script: &'static str,
        /// Calls `nf` where a failure must not end the script.
        failing: &'static str,
    }

    impl Shell {
        fn command(&self, script: &str) -> Command {
            let mut command = Command::new(self.name);
            command.args(self.flags).args(["-c", script]);
            command
        }

        fn check(&self) {
            if !installed(self.name, on_ci_linux()) {
                return;
            }
            let stage = Stage::new(self.name);
            let run = |script, dest: &Path, code| {
                stage.run(self.command(script), script, dest.as_os_str(), code)
            };
            for name in names() {
                let dest = stage.folder(name);
                let outcome = run(self.script, &dest, 0);
                assert_eq!(outcome.folder, bytes(&dest), "{}: {name:?}", self.name);
                assert_eq!(outcome.status, "0");
            }
            assert!(stage.args().starts_with("--cd-file|"));
            assert!(stage.args().ends_with("|a b|-x|--|*|"), "{}", stage.args());

            let dest = stage.folder(OsStr::new("after a failure"));
            let outcome = run(self.failing, &dest, 3);
            assert_eq!((outcome.status.as_str(), &outcome.folder[..]), ("3", bytes(&dest)));

            for nowhere in [Path::new(""), &stage.root.join("missing"), &stage.start()] {
                let outcome = run(self.script, nowhere, 0);
                assert_eq!(outcome.folder, bytes(&stage.start()), "{}", self.name);
            }
        }
    }

    #[test]
    fn bash() {
        Shell {
            name: "bash",
            flags: &["--norc", "--noprofile"],
            script: "set -euC\n\
                     shopt -s expand_aliases\n\
                     alias cd=false rm=false cat=false mktemp=false printf=false nf=false\n\
                     \\eval \"$(command nfar --init bash)\"\n\
                     \\nf 'a b' -x -- '*'\n\
                     \\builtin printf '0|%s' \"$PWD\" > \"$OUT\"\n",
            failing: "set -eu\n\
                      eval \"$(command nfar --init bash)\"\n\
                      rc=0; nf || rc=$?\n\
                      printf '%s|%s' \"$rc\" \"$PWD\" > \"$OUT\"\n",
        }
        .check();
    }

    #[test]
    fn zsh() {
        Shell {
            name: "zsh",
            flags: &["-f"],
            script: "set -eu -o noclobber\n\
                     alias cd=false rm=false cat=false mktemp=false printf=false nf=false\n\
                     \\eval \"$(command nfar --init zsh)\"\n\
                     \\nf 'a b' -x -- '*'\n\
                     \\builtin printf '0|%s' \"$PWD\" > \"$OUT\"\n",
            failing: "set -eu\n\
                      eval \"$(command nfar --init zsh)\"\n\
                      code=0; nf || code=$?\n\
                      printf '%s|%s' \"$code\" \"$PWD\" > \"$OUT\"\n",
        }
        .check();
    }

    #[test]
    fn fish() {
        Shell {
            name: "fish",
            flags: &["--no-config"],
            script: "alias cd=false; alias rm=false; alias cat=false; alias mktemp=false\n\
                     command nfar --init fish | source\n\
                     nf 'a b' -x -- '*'\n\
                     printf '%s|%s' $status $PWD >$OUT\n",
            failing: "command nfar --init fish | source\n\
                      nf\n\
                      printf '%s|%s' $status $PWD >$OUT\n",
        }
        .check();
    }
}

/// Windows may spell one folder two ways, long names and short.
fn same_folder(reported: &[u8], expected: &Path) -> bool {
    let reported = Path::new(std::str::from_utf8(reported).expect("a name that is text"));
    reported.canonicalize().unwrap() == expected.canonicalize().unwrap()
}

/// PowerShell 7, and on Windows also the 5.1 that comes with it.
#[test]
fn powershell() {
    const SCRIPT: &str = "Set-StrictMode -Version Latest\n\
        $ErrorActionPreference = 'Stop'\n\
        Invoke-Expression ([System.IO.File]::ReadAllText($env:FAKE_INIT))\n\
        nf 'a b' -x\n\
        [System.IO.File]::WriteAllText($env:OUT, \"$LASTEXITCODE|$((Get-Location).ProviderPath)\")\n";
    for (shell, required) in [("powershell", cfg!(windows)), ("pwsh", false)] {
        if !installed(shell, required) {
            continue;
        }
        let stage = Stage::new(shell);
        let run = |dest: &Path, code| {
            let mut command = Command::new(shell);
            command.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"]);
            command.arg(stage.root.join("script.ps1"));
            stage.run(command, SCRIPT, dest.as_os_str(), code)
        };
        for name in ["two words", "qu'ote", "$HOME `id`", "-dash", "glob[a]", "ünï 漢"] {
            let dest = stage.folder(OsStr::new(name));
            let outcome = run(&dest, 3);
            assert!(same_folder(&outcome.folder, &dest), "{shell}: {name}");
            assert_eq!(outcome.status, "3");
        }
        assert!(stage.args().contains("--cd-file"));
        for nowhere in [Path::new(""), &stage.root.join("missing")] {
            assert!(same_folder(&run(nowhere, 0).folder, &stage.start()), "{shell}");
        }
    }
}
