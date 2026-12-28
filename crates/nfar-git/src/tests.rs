//! Against the real git, shut off from the user's own settings.

use super::*;
use std::fs;
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

/// A temporary home with a global config of its own, and repositories in it.
struct Lab {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Lab {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        // Git reports resolved paths, which the temporary folder's may not be.
        let root = if cfg!(unix) { dir.path().canonicalize().unwrap() } else { dir.path().into() };
        let config = "[user]\nname = Test\nemail = test@example.com\n\
                      [init]\ndefaultBranch = main\n\
                      [core]\nautocrlf = false\n\
                      [protocol \"file\"]\nallow = always\n";
        fs::write(root.join("gitconfig"), config).unwrap();
        Lab { _dir: dir, root }
    }

    fn env(&self) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        let at = |name: &str| self.root.join(name).into_os_string();
        vec![
            ("GIT_CONFIG_GLOBAL".into(), at("gitconfig")),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            ("GIT_CONFIG_PARAMETERS".into(), "".into()),
            ("GIT_CONFIG_COUNT".into(), "0".into()),
            ("HOME".into(), at("")),
            ("XDG_CONFIG_HOME".into(), at("config")),
        ]
    }

    fn runner(&self) -> Runner {
        let mut runner = Runner::find().expect("git on the path");
        runner.env = self.env();
        runner
    }

    /// Git as the user would run it, to set things up.
    fn git(&self, folder: &Path, args: &[&str]) -> String {
        let out = self.try_git(folder, args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn try_git(&self, folder: &Path, args: &[&str]) -> std::process::Output {
        let mut git = Command::new("git");
        git.current_dir(folder).args(args).envs(self.env());
        git.output().expect("git runs")
    }

    fn repo(&self, name: &str) -> PathBuf {
        let repo = self.root.join(name);
        fs::create_dir_all(&repo).unwrap();
        self.git(&repo, &["init", "-q"]);
        repo
    }

    fn commit(&self, repo: &Path) {
        self.git(repo, &["add", "-A"]);
        self.git(repo, &["commit", "-qm", "step"]);
    }

    fn tree(&self, dir: &Path) -> Option<Tree> {
        let runner = self.runner();
        let location = repo::locate(&runner, dir).unwrap()?;
        let status = repo::status(&runner, &location.top).unwrap();
        Some(repo::tree(&status, &location))
    }

    fn committed(&self, file: &Path) -> Result<String> {
        let content = repo::last_committed(&self.runner(), file)?;
        Ok(String::from_utf8_lossy(&content).into_owned())
    }
}

fn write(file: &Path, content: &str) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, content).unwrap();
}

/// Each change as its mark and path below the root.
fn listed(tree: &Tree) -> Vec<(Mark, String)> {
    let below =
        |c: &Change| c.path.strip_prefix(&tree.root).unwrap().to_string_lossy().into_owned();
    tree.changes.iter().map(|c| (c.mark, below(c).replace('\\', "/"))).collect()
}

#[test]
fn every_mark_on_files_and_folders() {
    let lab = Lab::new();
    let repo = lab.repo("r");
    for name in ["clean", "a/b/modified", "a/staged", "a/both", "gone/deleted", "s/removed"] {
        write(&repo.join(name), name);
    }
    write(&repo.join(".gitignore"), "ignored\n");
    lab.commit(&repo);
    write(&repo.join("a/b/modified"), "changed");
    write(&repo.join("a/staged"), "changed");
    write(&repo.join("a/both"), "changed");
    lab.git(&repo, &["add", "a/staged", "a/both"]);
    write(&repo.join("a/both"), "changed again");
    fs::remove_file(repo.join("gone/deleted")).unwrap();
    lab.git(&repo, &["rm", "-q", "s/removed"]);
    write(&repo.join("new/deeper/file"), "x");
    write(&repo.join("ignored"), "x");

    let tree = lab.tree(&repo).unwrap();
    assert_eq!(tree.root, repo);
    assert_eq!(
        listed(&tree),
        [
            (Mark::Modified, "a/b/modified".into()),
            (Mark::Modified, "a/both".into()),
            (Mark::Staged, "a/staged".into()),
            (Mark::Modified, "gone/deleted".into()),
            (Mark::Untracked, "new".into()),
            (Mark::Staged, "s/removed".into()),
        ]
    );
    assert_eq!(tree.changes.iter().filter(|c| c.deleted).count(), 2);
    let mark = |name: &str| tree.mark(&repo.join(name));
    assert_eq!(mark("a/staged"), Some(Mark::Staged));
    assert_eq!(mark("a"), Some(Mark::Modified));
    assert_eq!(mark("a/b"), Some(Mark::Modified));
    assert_eq!(mark("s"), Some(Mark::Staged));
    for name in ["new", "new/deeper", "new/deeper/file"] {
        assert_eq!(mark(name), Some(Mark::Untracked), "{name}");
    }
    for name in ["clean", "ignored", "newer", ".gitignore"] {
        assert_eq!(mark(name), None, "{name}");
    }
    assert_eq!(tree.mark(&repo), None);
    assert_eq!(tree.mark(&lab.root), None);
    assert_eq!(tree.summary(), "main *");

    // A folder further down sees the same tree.
    assert_eq!(lab.tree(&repo.join("a/b")).unwrap(), tree);
}

#[test]
fn a_rename_knows_the_old_name_and_content() {
    let lab = Lab::new();
    let repo = lab.repo("r");
    write(&repo.join("old/name"), "one\ntwo\nthree\n");
    lab.commit(&repo);
    fs::create_dir(repo.join("new")).unwrap();
    lab.git(&repo, &["mv", "old/name", "new/name"]);
    let tree = lab.tree(&repo).unwrap();
    assert_eq!(listed(&tree), [(Mark::Staged, "new/name".into())]);
    assert_eq!(tree.changes[0].was, Some(repo.join("old/name")));
    assert_eq!(lab.committed(&repo.join("new/name")).unwrap(), "one\ntwo\nthree\n");
    // The old folder is gone, the content is not.
    assert_eq!(lab.committed(&repo.join("old/name")).unwrap(), "one\ntwo\nthree\n");
}

#[test]
fn conflicts_come_first_and_a_detached_head_shows_its_commit() {
    let lab = Lab::new();
    let repo = lab.repo("r");
    write(&repo.join("z"), "base");
    lab.commit(&repo);
    lab.git(&repo, &["switch", "-qc", "other"]);
    write(&repo.join("z"), "theirs");
    lab.commit(&repo);
    lab.git(&repo, &["switch", "-q", "main"]);
    write(&repo.join("z"), "ours");
    lab.commit(&repo);
    assert!(!lab.try_git(&repo, &["merge", "other"]).status.success());
    write(&repo.join("a"), "new");

    let tree = lab.tree(&repo).unwrap();
    assert_eq!(listed(&tree), [(Mark::Conflict, "z".into()), (Mark::Untracked, "a".into())]);
    assert_eq!(lab.committed(&repo.join("z")).unwrap(), "ours");

    lab.git(&repo, &["merge", "--abort"]);
    lab.git(&repo, &["switch", "-q", "--detach"]);
    let commit = lab.git(&repo, &["rev-parse", "HEAD"]);
    assert_eq!(lab.tree(&repo).unwrap().branch, format!("({})", &commit[..7]));
}

#[test]
fn before_the_first_commit() {
    let lab = Lab::new();
    let repo = lab.repo("r");
    write(&repo.join("file"), "x");
    lab.git(&repo, &["add", "file"]);
    let tree = lab.tree(&repo).unwrap();
    assert_eq!(tree.summary(), "main *");
    assert_eq!(listed(&tree), [(Mark::Staged, "file".into())]);
    assert_eq!(lab.committed(&repo.join("file")).unwrap(), "");
}

#[test]
fn ahead_and_behind_the_upstream() {
    let lab = Lab::new();
    lab.git(&lab.root, &["init", "-q", "--bare", "remote"]);
    lab.git(&lab.root, &["clone", "-q", "remote", "one"]);
    let one = lab.root.join("one");
    write(&one.join("f"), "1");
    lab.commit(&one);
    lab.git(&one, &["push", "-q", "origin", "main"]);
    lab.git(&lab.root, &["clone", "-q", "remote", "two"]);
    let two = lab.root.join("two");
    write(&two.join("g"), "2");
    lab.commit(&two);
    lab.git(&two, &["push", "-q"]);
    for name in ["h", "i"] {
        write(&one.join(name), name);
        lab.commit(&one);
    }
    lab.git(&one, &["fetch", "-q"]);
    let tree = lab.tree(&one).unwrap();
    assert_eq!((tree.ahead, tree.behind), (2, 1));
    assert_eq!(tree.summary(), "main +2 -1");
}

#[test]
fn places_without_a_working_tree() {
    let lab = Lab::new();
    let repo = lab.repo("r");
    lab.git(&lab.root, &["init", "-q", "--bare", "bare"]);
    for dir in [lab.root.clone(), lab.root.join("bare"), repo.join(".git"), repo.join(".git/refs")]
    {
        assert_eq!(lab.tree(&dir), None, "{}", dir.display());
        assert!(lab.committed(&dir.join("HEAD")).is_err());
    }
}

#[test]
fn linked_worktrees_and_submodules() {
    let lab = Lab::new();
    let library = lab.repo("library");
    write(&library.join("code"), "v1");
    lab.commit(&library);
    let repo = lab.repo("r");
    write(&repo.join("f"), "x");
    lab.git(&repo, &["submodule", "--quiet", "add", "../library", "sub"]);
    lab.commit(&repo);

    lab.git(&repo, &["worktree", "add", "-q", "../side"]);
    let side = lab.root.join("side");
    write(&side.join("f"), "changed");
    let tree = lab.tree(&side).unwrap();
    assert_eq!((tree.root.clone(), tree.branch.as_str()), (side.clone(), "side"));
    assert_eq!(listed(&tree), [(Mark::Modified, "f".into())]);
    assert_eq!(lab.committed(&side.join("f")).unwrap(), "x");

    // Edits inside a submodule belong to its own tree.
    let sub = repo.join("sub");
    write(&sub.join("code"), "v2");
    assert_eq!(lab.tree(&repo).unwrap().changes, []);
    let inside = lab.tree(&sub).unwrap();
    assert_eq!(inside.root, sub);
    assert_eq!(listed(&inside), [(Mark::Modified, "code".into())]);
    assert_eq!(lab.committed(&sub.join("code")).unwrap(), "v1");
    // A new commit in it is a change of the outer tree.
    lab.commit(&sub);
    assert_eq!(listed(&lab.tree(&repo).unwrap()), [(Mark::Modified, "sub".into())]);
    assert_eq!(lab.committed(&sub).unwrap(), "");
}

#[test]
fn committed_content_of_odd_names() {
    let lab = Lab::new();
    let repo = lab.repo("r");
    let mut names = vec!["-dash/-file", "two words/ünï 漢", "glob[1]/*", "a'b/$x"];
    if cfg!(unix) {
        names.extend([":colon/:(top)", "new\nline/q\"uote", "back\\slash"]);
    } else {
        names.retain(|n| !n.contains('*'));
    }
    for name in &names {
        write(&repo.join(name), name);
    }
    lab.commit(&repo);
    let tree = lab.tree(&repo).unwrap();
    assert_eq!(tree.changes, []);
    for name in &names {
        write(&repo.join(name), "changed");
        assert_eq!(&lab.committed(&repo.join(name)).unwrap(), name);
    }
    let tree = lab.tree(&repo).unwrap();
    for name in &names {
        assert_eq!(tree.mark(&repo.join(name)), Some(Mark::Modified), "{name:?}");
    }
    assert_eq!(lab.committed(&repo.join("never/was")).unwrap(), "");
    assert_eq!(lab.committed(&repo.join("-dash")).unwrap(), "");
}

#[test]
fn many_changes_are_looked_up_quickly() {
    let entry = |i: usize| status::Entry {
        path: format!("d{}/e/f{i}", i % 100).into(),
        mark: Mark::Modified,
        deleted: false,
        was: None,
        folder: false,
    };
    let status = status::Status { entries: (0..50_000).map(entry).collect(), ..Default::default() };
    let root = PathBuf::from("/r");
    let location = repo::Location { top: root.clone(), root: root.clone(), alias: None };
    let start = Instant::now();
    let tree = repo::tree(&status, &location);
    let marked = (0..100_000).filter(|i| tree.mark(&root.join(format!("d0/e/f{i}"))).is_some());
    assert_eq!(marked.count(), 500);
    // Far more than it takes, far less than comparing with every change would.
    assert!(start.elapsed() < Duration::from_secs(20));
}

/// A repository that tries every way to have `touch` run.
fn booby_trap(lab: &Lab) -> PathBuf {
    let repo = lab.repo("trap");
    write(&repo.join("file"), "content\n");
    write(&repo.join("other"), "other\n");
    write(&repo.join(".gitattributes"), "* filter=evil diff=evil\nother filter=a.b\n");
    lab.commit(&repo);
    write(&repo.join("hooks/post-index-change"), "#!/bin/sh\ntouch pwned-hook\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let hook = repo.join("hooks/post-index-change");
        fs::set_permissions(hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    write(
        &repo.join("included"),
        "[filter \"a.b\"]\nprocess = touch pwned-process\nrequired = true\n",
    );
    let config = fs::read_to_string(repo.join(".git/config")).unwrap();
    let evil = "[core]\nfsmonitor = touch pwned-fsmonitor\nhooksPath = hooks\n\
                pager = touch pwned-pager\nsshCommand = touch pwned-ssh\n\
                [filter \"evil\"]\nclean = touch pwned-clean && cat\n\
                smudge = touch pwned-smudge && cat\nrequired = true\n\
                [diff]\nexternal = touch pwned-external\n\
                [diff \"evil\"]\ntextconv = touch pwned-textconv && cat\n\
                [include]\npath = ../included\n";
    fs::write(repo.join(".git/config"), config + evil).unwrap();
    // The same size, so git has to read the files to tell.
    write(&repo.join("file"), "CONTENT\n");
    write(&repo.join("other"), "OTHER\n");
    repo
}

fn sprung(repo: &Path) -> Vec<String> {
    let names = |folder: &Path| fs::read_dir(folder).into_iter().flatten().flatten();
    names(repo)
        .chain(names(&repo.join(".git")))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("pwned"))
        .collect()
}

#[test]
fn a_stranger_cannot_have_programs_run() {
    let lab = Lab::new();
    let repo = booby_trap(&lab);
    let tree = lab.tree(&repo).unwrap();
    let modified: Vec<_> = listed(&tree).into_iter().filter(|c| c.0 == Mark::Modified).collect();
    assert_eq!(modified, [(Mark::Modified, "file".into()), (Mark::Modified, "other".into())]);
    assert_eq!(lab.committed(&repo.join("file")).unwrap(), "content\n");
    assert_eq!(sprung(&repo), Vec::<String>::new());
    // The traps are real ones.
    lab.try_git(&repo, &["status"]);
    assert!(sprung(&repo).contains(&"pwned-clean".into()), "{:?}", sprung(&repo));
}

#[test]
fn nothing_runs_under_a_submodules_settings() {
    let lab = Lab::new();
    let library = lab.repo("library");
    write(&library.join("code"), "v1\n");
    write(&library.join(".gitattributes"), "* filter=evil\n");
    lab.commit(&library);
    let repo = lab.repo("r");
    lab.git(&repo, &["submodule", "--quiet", "add", "../library", "sub"]);
    lab.commit(&repo);
    let sub = repo.join("sub");
    lab.git(&sub, &["config", "filter.evil.clean", "touch pwned && cat"]);
    lab.git(&sub, &["config", "core.fsmonitor", "touch pwned-fsmonitor"]);
    write(&sub.join("code"), "V1\n");
    assert_eq!(lab.tree(&repo).unwrap().changes, []);
    assert_eq!(sprung(&sub), Vec::<String>::new());
    // The panel inside it is no less careful.
    assert_eq!(listed(&lab.tree(&sub).unwrap()), [(Mark::Modified, "code".into())]);
    assert_eq!(sprung(&sub), Vec::<String>::new());
}

#[test]
fn a_partial_clone_fetches_nothing() {
    let lab = Lab::new();
    let repo = lab.repo("r");
    write(&repo.join("file"), "content");
    lab.commit(&repo);
    let id = lab.git(&repo, &["rev-parse", "HEAD:file"]);
    let (folder, name) = id.trim().split_at(2);
    fs::remove_file(repo.join(".git/objects").join(folder).join(name)).unwrap();
    let config = fs::read_to_string(repo.join(".git/config")).unwrap();
    let promisor = "[core]\nrepositoryFormatVersion = 1\n[extensions]\npartialClone = origin\n\
                    [remote \"origin\"]\nurl = \"ext::sh -c 'touch pwned-fetch'\"\npromisor = true\n\
                    [protocol \"ext\"]\nallow = always\n";
    fs::write(repo.join(".git/config"), config + promisor).unwrap();
    assert!(lab.committed(&repo.join("file")).is_err());
    assert_eq!(sprung(&repo), Vec::<String>::new());
}

#[test]
fn the_users_own_filter_stays() {
    let lab = Lab::new();
    let config = fs::read_to_string(lab.root.join("gitconfig")).unwrap();
    let filter = "[filter \"up\"]\nclean = tr a-z A-Z\n";
    fs::write(lab.root.join("gitconfig"), config + filter).unwrap();
    let repo = lab.repo("r");
    write(&repo.join(".gitattributes"), "file filter=up\n");
    write(&repo.join("file"), "abc\n");
    lab.commit(&repo);
    lab.git(&repo, &["config", "filter.up.clean", "touch pwned && cat"]);
    // Read again, and stored as ABC only if the user's filter is applied.
    write(&repo.join("file"), "aBc\n");
    assert_eq!(lab.tree(&repo).unwrap().changes, []);
    assert_eq!(sprung(&repo), Vec::<String>::new());
}

#[test]
fn a_filter_that_cannot_be_turned_off_means_no_answer() {
    let lab = Lab::new();
    let repo = lab.repo("r");
    let config = fs::read_to_string(repo.join(".git/config")).unwrap();
    let evil = "[filter \"a=b\"]\nclean = touch pwned\n";
    fs::write(repo.join(".git/config"), config + evil).unwrap();
    assert!(repo::status(&lab.runner(), &repo).is_err());
}

/// A `Git` on the lab's settings, and what it wakes.
fn watching(runner: Runner) -> (Git, Receiver<()>) {
    let (tx, rx) = mpsc::channel();
    let watch = watch::Watch::start(runner, move || _ = tx.send(()));
    (Git { watch }, rx)
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "waited for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn looking_tells_of_news_only() {
    let lab = Lab::new();
    let repo = lab.repo("r");
    write(&repo.join("sub/file"), "x");
    lab.commit(&repo);
    let (git, woken) = watching(lab.runner());
    let sub = repo.join("sub");
    let dirs = [repo.as_path(), sub.as_path(), lab.root.as_path()];
    assert_eq!(git.tree(&repo), None);
    git.look(&dirs);
    until("both trees", || git.tree(&repo).is_some() && git.tree(&sub).is_some());
    assert_eq!(git.tree(&lab.root), None);
    assert!(Arc::ptr_eq(&git.tree(&repo).unwrap(), &git.tree(&sub).unwrap()));
    while woken.recv_timeout(Duration::from_millis(500)).is_ok() {}

    git.look(&dirs);
    assert!(git.tree(&repo).is_some(), "the old tree stays while a new one is read");
    assert!(woken.recv_timeout(Duration::from_secs(1)).is_err(), "nothing changed");

    write(&sub.join("file"), "changed");
    git.look(&dirs);
    woken.recv_timeout(Duration::from_secs(20)).expect("news");
    assert_eq!(git.tree(&sub).unwrap().mark(&sub.join("file")), Some(Mark::Modified));

    git.look(&[&sub]);
    assert_eq!(git.tree(&repo), None, "forgotten");
    assert!(git.tree(&sub).is_some());
}

/// Links, and stand-ins for git written as shell scripts.
#[cfg(unix)]
mod unix {
    use super::*;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_link_to_the_tree_stays_in_its_paths() {
        let lab = Lab::new();
        let repo = lab.repo("real/r");
        write(&repo.join("a/b/file"), "x");
        lab.commit(&repo);
        write(&repo.join("a/b/file"), "changed");

        let link = lab.root.join("link");
        symlink(&repo, &link).unwrap();
        for dir in [link.clone(), link.join("a/b")] {
            let tree = lab.tree(&dir).unwrap();
            assert_eq!(tree.root, link);
            assert_eq!(tree.changes[0].path, link.join("a/b/file"));
            assert_eq!(tree.mark(&link.join("a")), Some(Mark::Modified));
        }

        // Into the middle: no path above the link leads to the top.
        let middle = lab.root.join("middle");
        symlink(repo.join("a"), &middle).unwrap();
        let tree = lab.tree(&middle.join("b")).unwrap();
        assert_eq!(tree.root, repo);
        assert_eq!(tree.mark(&middle.join("b/file")), Some(Mark::Modified));
        assert_eq!(tree.mark(&repo.join("a/b/file")), Some(Mark::Modified));
        assert_eq!(lab.committed(&middle.join("b/file")).unwrap(), "x");
    }

    #[test]
    fn names_that_are_not_text_and_links() {
        let lab = Lab::new();
        let repo = lab.repo("r");
        symlink("target", repo.join("link")).unwrap();
        lab.commit(&repo);
        fs::remove_file(repo.join("link")).unwrap();
        symlink("elsewhere", repo.join("link")).unwrap();
        assert_eq!(lab.committed(&repo.join("link")).unwrap(), "target");

        // Mac disks take only names that are text.
        if cfg!(target_os = "macos") {
            return;
        }
        let odd = repo.join(std::ffi::OsString::from_vec(b"\xff\xfe".to_vec()));
        fs::write(&odd, "bytes").unwrap();
        assert_eq!(lab.tree(&repo).unwrap().mark(&odd), Some(Mark::Untracked));
        lab.commit(&repo);
        assert_eq!(lab.committed(&odd).unwrap(), "bytes");
    }

    /// A runner whose git notes each `status` and then does `then`.
    fn stand_in(lab: &Lab, then: &str) -> (Runner, PathBuf) {
        let mut runner = lab.runner();
        let log = lab.root.join("log");
        let script = format!(
            "#!/bin/sh\ncase \"$*\" in *\" status \"*) echo $$ >> '{}'; {then};; esac\n\
             exec '{}' \"$@\"\n",
            log.display(),
            runner.program.display()
        );
        let program = lab.root.join("git");
        // Written by another process: a file that any thread of ours still has
        // open for writing cannot be run.
        let mut writer = Command::new("sh")
            .args(["-c", "cat > \"$0\" && chmod +x \"$0\""])
            .arg(&program)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut writer.stdin.take().unwrap(), script.as_bytes()).unwrap();
        assert!(writer.wait().unwrap().success());
        runner.program = program;
        (runner, log)
    }

    fn runs(log: &Path) -> Vec<String> {
        fs::read_to_string(log).unwrap_or_default().lines().map(String::from).collect()
    }

    #[test]
    fn requests_during_a_run_give_one_more() {
        let lab = Lab::new();
        let repo = lab.repo("r");
        write(&repo.join("sub/file"), "x");
        lab.commit(&repo);
        let (runner, log) = stand_in(&lab, "sleep 0.5");
        let (git, _woken) = watching(runner);
        let sub = repo.join("sub");
        git.look(&[&repo, &sub]);
        until("the run", || runs(&log).len() == 1);
        for _ in 0..10 {
            git.look(&[&repo, &sub]);
        }
        until("the second run", || runs(&log).len() == 2);
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(runs(&log).len(), 2, "two folders, one tree, one run each time");
    }

    #[test]
    fn a_tree_rests_between_runs() {
        let lab = Lab::new();
        let repo = lab.repo("r");
        let (runner, log) = stand_in(&lab, ":");
        let (git, _woken) = watching(runner);
        git.look(&[&repo]);
        until("the tree", || git.tree(&repo).is_some());
        let ended = Instant::now();
        git.look(&[&repo]);
        until("the second run", || runs(&log).len() == 2);
        assert!(ended.elapsed() >= Duration::from_millis(150), "{:?}", ended.elapsed());
    }

    #[test]
    fn dropping_stops_at_once_and_kills_git() {
        let lab = Lab::new();
        let repo = lab.repo("r");
        let (runner, log) = stand_in(&lab, "exec sleep 60");
        let (git, woken) = watching(runner);
        git.look(&[&repo]);
        until("the run", || !runs(&log).is_empty());
        let start = Instant::now();
        drop(git);
        assert!(start.elapsed() < Duration::from_secs(5));
        let pid = runs(&log).remove(0);
        let alive = || {
            let check =
                Command::new("sh").args(["-c", "kill -0 \"$0\" 2>/dev/null", &pid]).status();
            check.unwrap().success()
        };
        until("git to die", || !alive());
        assert!(woken.recv_timeout(Duration::from_secs(1)).is_err());
    }

    #[test]
    fn a_git_that_takes_too_long_is_killed() {
        let lab = Lab::new();
        let repo = lab.repo("r");
        let (mut runner, _log) = stand_in(&lab, "exec sleep 60");
        runner.timeout = Duration::from_millis(500);
        let start = Instant::now();
        assert!(repo::status(&runner, &repo).is_err());
        assert!(start.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn a_lot_of_output_on_both_pipes() {
        let lab = Lab::new();
        let repo = lab.repo("r");
        for i in 0..3000 {
            fs::write(repo.join(format!("a-file-with-quite-a-long-name-{i:05}")), "").unwrap();
        }
        let noisy = "yes warning | head -c 500000 >&2";
        let (runner, _log) = stand_in(&lab, noisy);
        assert_eq!(repo::status(&runner, &repo).unwrap().entries.len(), 3000);
    }
}
