use super::*;
use crate::data::MAX_RANK_SUM;
use std::fs;
use std::thread;
use std::time::Duration;

const NOW: u64 = 1_800_000_000;
const HOUR: u64 = 60 * 60;
const DAY: u64 = 24 * HOUR;

struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        Home { dir: tempfile::tempdir().expect("temp dir") }
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("nfar").join("state.json")
    }

    fn load(&self) -> State {
        State::load(&self.file())
    }

    fn write(&self, text: &str) {
        fs::create_dir_all(self.file().parent().unwrap()).unwrap();
        fs::write(self.file(), text).unwrap();
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.file().parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

/// A name that no `String` can hold, where the system allows such names.
fn odd_path() -> PathBuf {
    #[cfg(unix)]
    let name: std::ffi::OsString = std::os::unix::ffi::OsStringExt::from_vec(b"/a/\xff\xfe".into());
    #[cfg(windows)]
    let name: std::ffi::OsString =
        std::os::windows::ffi::OsStringExt::from_wide(&[0x43, 0x3a, 0x5c, 0xd800, 0x61]);
    name.into()
}

fn panel(dir: impl Into<PathBuf>, sort: SortMode, view: ViewMode) -> PanelMemory {
    PanelMemory { dir: dir.into(), sort, reverse: sort != SortMode::Name, view }
}

fn found(state: &State, query: &str) -> Vec<String> {
    places::find(&state.data, query, NOW)
        .into_iter()
        .map(|p| p.path.to_string_lossy().replace('\\', "/"))
        .collect()
}

#[test]
fn everything_comes_back() {
    let home = Home::new();
    let odd = odd_path();
    let plain = PathBuf::from("/q\"uo\\te\n $x ünï");
    let panels = [
        panel(odd.clone(), SortMode::Modified, ViewMode::Full),
        panel(plain.clone(), SortMode::Unsorted, ViewMode::Brief),
    ];
    let mut state = home.load();
    state.set_panels(panels.clone());
    state.add_command("ls -l");
    state.add_command("echo 'ü'\nsecond line");
    state.visit(&odd);
    state.visit(&plain);
    assert!(state.toggle_bookmark(&odd));
    state.save().unwrap();

    let again = home.load();
    assert_eq!(again.panels(), Some(panels));
    assert_eq!(again.commands(), ["ls -l", "echo 'ü'\nsecond line"]);
    assert_eq!(again.data.bookmarks, std::slice::from_ref(&odd));
    assert_eq!(again.data.visited, state.data.visited);
    assert_eq!(again.places("")[0], Place { path: odd, kind: PlaceKind::Bookmark });
    assert_eq!(again.places("")[1], Place { path: plain, kind: PlaceKind::Visited });
}

#[test]
fn every_mode_has_a_name() {
    let home = Home::new();
    let sorts = [
        SortMode::Name,
        SortMode::Extension,
        SortMode::Modified,
        SortMode::Size,
        SortMode::Unsorted,
    ];
    for (i, sort) in sorts.into_iter().enumerate() {
        let view = [ViewMode::Brief, ViewMode::Medium, ViewMode::Full][i % 3];
        let panels = [panel("/l", sort, view), panel("/r", sort, view)];
        let mut state = home.load();
        state.set_panels(panels.clone());
        state.save().unwrap();
        assert_eq!(home.load().panels(), Some(panels));
    }
}

#[test]
fn commands_move_to_the_end_and_are_capped() {
    let home = Home::new();
    let mut state = home.load();
    for line in ["one", "two", " secret", "", "  ", "\t", "one"] {
        state.add_command(line);
    }
    assert_eq!(state.commands(), ["two", "one"]);
    for i in 0..1100 {
        state.add_command(&format!("c{i}"));
    }
    state.save().unwrap();
    let lines = home.load().commands();
    assert_eq!(lines.len(), 1000);
    assert_eq!((lines[0].as_str(), lines[999].as_str()), ("c100", "c1099"));
}

#[test]
fn two_instances_merge() {
    let home = Home::new();
    let mut start = home.load();
    start.add_command("old");
    start.toggle_bookmark(Path::new("/drop"));
    start.toggle_bookmark(Path::new("/keep"));
    start.visit_at(Path::new("/gone"), NOW);
    start.set_panels(Default::default());
    start.save().unwrap();

    let mut first = home.load();
    let mut second = home.load();
    first.add_command("from first");
    first.visit_at(Path::new("/shared"), NOW);
    first.toggle_bookmark(Path::new("/new"));
    second.add_command("from second");
    second.visit_at(Path::new("/shared"), NOW - 5);
    assert!(!second.toggle_bookmark(Path::new("/drop")));
    second.forget(Path::new("/gone"));
    let panels =
        [panel("/l", SortMode::Size, ViewMode::Full), panel("/r", SortMode::Name, ViewMode::Full)];
    second.set_panels(panels.clone());
    second.save().unwrap();
    first.save().unwrap();

    let all = home.load();
    assert_eq!(all.commands(), ["old", "from second", "from first"]);
    assert_eq!(found(&all, ""), ["/keep", "/new", "/shared"]);
    assert_eq!(all.data.visited.len(), 1);
    assert_eq!((all.data.visited[0].rank, all.data.visited[0].time), (2.0, NOW));
    // The first never touched the panels, so it leaves the second's alone.
    assert_eq!(all.panels(), Some(panels));
    assert_eq!(first.commands(), all.commands());
    assert_eq!(first.panels(), all.panels());
}

#[test]
fn saving_again_counts_nothing_twice() {
    let home = Home::new();
    let mut state = home.load();
    state.save().unwrap();
    assert!(!home.file().exists(), "nothing to say, so nothing is written");
    state.visit_at(Path::new("/a"), NOW);
    state.save().unwrap();
    fs::remove_file(home.file()).unwrap();
    state.save().unwrap();
    assert!(!home.file().exists());
    state.add_command("x");
    state.save().unwrap();
    assert!(home.load().data.visited.is_empty(), "a saved visit is not replayed");
}

#[test]
fn an_immediate_repeat_is_not_a_visit() {
    let mut state = State::default();
    for dir in ["/", "/", "/a", "/a/", "/"] {
        state.visit_at(Path::new(dir), NOW);
    }
    state.visit_at(Path::new(""), NOW);
    let ranks: Vec<_> = state.data.visited.iter().map(|v| v.rank).collect();
    assert_eq!(ranks, [2.0, 1.0]);
    state.forget(Path::new("/"));
    state.visit_at(Path::new("/"), NOW);
    assert_eq!(state.data.visited.len(), 2);
}

#[test]
fn old_habits_fade() {
    let mut state = State::default();
    let big = data::Visited { path: "/big".into(), rank: MAX_RANK_SUM - 1.5, time: NOW };
    let once = data::Visited { path: "/once".into(), rank: 1.0, time: NOW };
    state.data.visited = vec![big, once];
    state.visit_at(Path::new("/new"), NOW);
    let left: Vec<_> = state.data.visited.iter().map(|v| (v.path.clone(), v.rank)).collect();
    assert_eq!(left, [("/big".into(), (MAX_RANK_SUM - 1.5) * 0.9), (PathBuf::from("/new"), 1.0)]);
}

#[test]
fn places_are_ordered_by_rank_and_age() {
    let mut state = State::default();
    let visits = [("/hour", 1, 10), ("/day", 1, 2 * HOUR), ("/week", 5, 2 * DAY)];
    for (dir, times, age) in visits.into_iter().chain([("/long", 7, 30 * DAY)]) {
        for _ in 0..times {
            state.last_visit = None;
            state.visit_at(Path::new(dir), NOW - age);
        }
    }
    state.toggle_bookmark(Path::new("/z"));
    state.toggle_bookmark(Path::new("/long"));
    state.toggle_bookmark(Path::new("/b"));
    // Scores: /hour 4, /week 2.5, /day 2; bookmarks stay as added.
    assert_eq!(found(&state, ""), ["/z", "/long", "/b", "/hour", "/week", "/day"]);
    assert_eq!(state.places("long")[0].kind, PlaceKind::Bookmark);
    assert_eq!(state.places("long").len(), 1);
}

#[test]
fn a_clock_that_went_back_is_no_trouble() {
    let mut state = State::default();
    state.visit_at(Path::new("/later"), NOW + DAY);
    state.visit_at(Path::new("/now"), NOW);
    assert_eq!(found(&state, ""), ["/later", "/now"]);
}

#[test]
fn words_match_in_order_and_end_at_the_folder() {
    let mut state = State::default();
    for dir in ["/", "/Work/Nfar/src", "/work/nfar", "/nfar/work"] {
        state.visit_at(Path::new(dir), NOW);
    }
    assert_eq!(found(&state, "NFAR"), ["/work/nfar"]);
    assert_eq!(found(&state, "work src"), ["/Work/Nfar/src"]);
    assert_eq!(found(&state, "nfar work"), ["/nfar/work"]);
    assert_eq!(found(&state, "nfar/"), ["/Work/Nfar/src", "/nfar/work"]);
    assert_eq!(found(&state, "/"), ["/", "/Work/Nfar/src", "/nfar/work", "/work/nfar"]);
    // Nothing fits strictly, so the words may be anywhere.
    assert_eq!(found(&state, "src nfar"), ["/Work/Nfar/src"]);
    assert!(found(&state, "nothing").is_empty());
}

#[test]
fn trust_is_for_one_file_with_one_content() {
    let home = Home::new();
    home.write(r#"{"commands": ["from before there was trust"]}"#);
    let mut state = home.load();
    assert_eq!(state.commands().len(), 1);
    let file = odd_path();
    assert!(!state.trusts(&file, b"make"));
    state.trust(&file, b"make");
    assert!(state.trusts(&file, b"make"));
    assert!(!state.trusts(&file, b"make "));
    assert!(!state.trusts(Path::new("/other"), b"make"));
    state.save().unwrap();
    let mut again = home.load();
    assert!(again.trusts(&file, b"make"));
    again.trust(&file, b"new");
    assert!(!again.trusts(&file, b"make"));
    assert_eq!(again.data.trusted.len(), 1);
}

#[test]
fn paths_are_trusted_exactly_as_written() {
    let mut state = State::default();
    state.trust(Path::new("/a/menu"), b"x");
    for other in ["/a//menu", "/a/./menu", "/a/menu/", "/A/menu"] {
        assert!(!state.trusts(Path::new(other), b"x"), "{other}");
    }
}

#[test]
fn trust_merges_and_only_the_latest_are_kept() {
    let home = Home::new();
    let mut first = home.load();
    let mut second = home.load();
    for i in 0..150 {
        first.trust(Path::new(&format!("/first/{i}")), b"x");
        second.trust(Path::new(&format!("/second/{i}")), b"x");
    }
    first.save().unwrap();
    second.save().unwrap();
    let all = home.load();
    assert_eq!(all.data.trusted.len(), 200);
    assert!(!all.trusts(Path::new("/first/99"), b"x"));
    assert!(all.trusts(Path::new("/first/100"), b"x"));
    assert!(all.trusts(Path::new("/second/0"), b"x"));
}

#[test]
fn a_damaged_file_is_kept() {
    let home = Home::new();
    for (number, text) in ["{ not json", "[1]"].into_iter().enumerate() {
        home.write(text);
        let mut state = home.load();
        assert!(state.commands().is_empty());
        state.save().unwrap();
        assert_eq!(fs::read_to_string(home.file()).unwrap(), text, "nothing to save yet");
        state.add_command(&format!("after {number}"));
        state.save().unwrap();
        assert_eq!(home.load().commands(), [format!("after {number}")]);
    }
    let kept = |name: &str| fs::read_to_string(home.file().with_file_name(name)).unwrap();
    assert_eq!(kept("state.json.damaged"), "{ not json");
    assert_eq!(kept("state.json.damaged.1"), "[1]");
}

#[test]
fn a_file_damaged_later_keeps_what_we_know() {
    let home = Home::new();
    let mut state = home.load();
    state.add_command("known");
    state.save().unwrap();
    home.write("junk");
    state.add_command("new");
    state.save().unwrap();
    assert_eq!(home.load().commands(), ["known", "new"]);
}

#[test]
fn one_broken_entry_does_not_lose_the_others() {
    let home = Home::new();
    home.write(
        r#"{"future": 1, "commands": ["a", 7, "b"], "bookmarks": [null, "/b", {"odd": 1}],
            "visited": [{"rank": 3}, {"path": "/v"}, {"path": "/w", "rank": "x", "new": 2}],
            "panels": [{"dir": "/l", "sort": "colour"}, {"dir": "/r", "view": "full"}]}"#,
    );
    let state = home.load();
    assert_eq!(state.commands(), ["a", "b"]);
    assert_eq!(found(&state, ""), ["/b", "/v", "/w"]);
    let left = PanelMemory { dir: "/l".into(), ..Default::default() };
    let right = PanelMemory { dir: "/r".into(), view: ViewMode::Full, ..Default::default() };
    assert_eq!(state.panels(), Some([left, right]));
}

#[test]
fn saves_at_the_same_moment_lose_nothing() {
    let home = Home::new();
    let file = home.file();
    thread::scope(|scope| {
        for who in 0..8 {
            let file = &file;
            scope.spawn(move || {
                let mut state = State::load(file);
                for turn in 0..5 {
                    state.add_command(&format!("{who} {turn}"));
                    state.toggle_bookmark(Path::new(&format!("/{who}/{turn}")));
                    state.last_visit = None;
                    state.visit_at(Path::new("/shared"), NOW);
                    state.save().unwrap();
                }
            });
        }
    });
    let all = home.load();
    assert_eq!(all.commands().len(), 40);
    assert_eq!(all.data.bookmarks.len(), 40);
    assert_eq!(all.data.visited[0].rank, 40.0);
    assert_eq!(home.names(), ["state.json", "state.json.lock"]);
}

#[test]
fn a_held_lock_delays_but_does_not_stop_a_save() {
    let home = Home::new();
    home.write("{}");
    let held = fs::File::create(home.file().with_file_name("state.json.lock")).unwrap();
    held.lock().unwrap();
    let mut state = home.load();
    state.add_command("x");
    let start = std::time::Instant::now();
    state.save().unwrap();
    assert!(start.elapsed().as_secs() < 10);
    assert_eq!(home.load().commands(), ["x"]);
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn only_the_user_can_read_it() {
        let home = Home::new();
        let file = home.dir.path().join("new/deeper/state.json");
        let mut state = State::load(&file);
        state.add_command("x");
        state.save().unwrap();
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(&file.with_file_name("state.json.lock")), 0o600);
        assert_eq!(mode(file.parent().unwrap()), 0o700);
        assert_eq!(mode(&home.dir.path().join("new")), 0o700);
    }

    #[test]
    fn a_link_stays_a_link() {
        let home = Home::new();
        let real = home.dir.path().join("dotfiles/real.json");
        fs::create_dir_all(home.file().parent().unwrap()).unwrap();
        // Relative, and at first leading nowhere.
        symlink("../dotfiles/real.json", home.file()).unwrap();
        for line in ["one", "two"] {
            let mut state = home.load();
            state.add_command(line);
            state.save().unwrap();
        }
        assert!(home.file().symlink_metadata().unwrap().is_symlink());
        assert_eq!(State::load(&real).commands(), ["one", "two"]);
    }

    #[test]
    fn a_file_we_may_not_read_is_not_overwritten() {
        let home = Home::new();
        home.write("secret");
        fs::set_permissions(home.file(), fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads it all the same, so there is nothing to check.
        if fs::read(home.file()).is_ok() {
            return;
        }
        let mut state = home.load();
        state.add_command("x");
        assert!(state.save().is_err());
        fs::set_permissions(home.file(), fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::read_to_string(home.file()).unwrap(), "secret");
    }
}

#[test]
fn a_file_that_cannot_be_read_is_not_overwritten() {
    // A folder in its place fails to read for every user, root too.
    let home = Home::new();
    fs::create_dir_all(home.file()).unwrap();
    let mut state = home.load();
    state.add_command("x");
    assert!(state.save().is_err());
    assert!(home.file().is_dir());
}

#[test]
fn a_long_queue_is_waited_for() {
    let home = Home::new();
    let file = home.file();
    home.write(r#"{"commands": ["first"]}"#);
    let held = fs::File::create(file.with_file_name("state.json.lock")).unwrap();
    held.lock().unwrap();
    thread::scope(|scope| {
        let ours = scope.spawn(|| {
            let mut state = State::load(&file);
            state.add_command("ours");
            state.save().unwrap();
        });
        // Longer than anyone waits for a lock that is not passed on.
        for n in 0..6 {
            thread::sleep(Duration::from_millis(500));
            home.write(&format!(r#"{{"commands": ["{}"]}}"#, "x".repeat(n + 1)));
        }
        assert!(!ours.is_finished(), "saved while someone else was at it");
        drop(held);
    });
    assert_eq!(home.load().commands(), ["xxxxxx", "ours"]);
}
