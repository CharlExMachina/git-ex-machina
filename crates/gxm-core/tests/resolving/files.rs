//! Resolving files that aren't plain UTF-8 text ending in a newline: each is resolved exactly,
//! or not shown as if it could be.

use gxm_core::resolve::{Choice, Event, Side};

use crate::fixture::{A, CLEAN, Fixture, Window};

#[test]
fn a_side_taken_is_that_side_to_the_byte() {
    // No newline at the end of the file, on either side.
    let bare = ("bare.txt", Some("1\n2"), Some("1\nours"), Some("1\ntheirs"));
    let crlf = ("crlf.txt", Some("1\r\n2\r\n3\r\n"), Some("1\r\nours\r\n3\r\n"), Some("1\r\ntheirs\r\n3\r\n"));
    let f = Fixture::new(&[bare, crlf]);
    for (side, last) in [(Side::Yours, "ours"), (Side::Base, "theirs")] {
        let mut m = f.begin();
        assert_eq!(m.total(), 2);
        f.take_all(&mut m, side);
        assert_eq!(f.read("bare.txt"), format!("1\n{last}"));
        assert_eq!(f.read("crlf.txt"), format!("1\r\n{last}\r\n3\r\n"));
        f.abort(&m).unwrap();
    }
}

#[test]
fn a_name_git_would_quote_or_expand_is_a_file_like_any_other() {
    let text = |name| (name, A.1, A.2, A.3);
    let f = Fixture::new(&[text("Übersicht über.txt"), text("[ab]*.txt"), CLEAN]);
    let mut m = f.begin();
    let paths: Vec<&str> = m.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["[ab]*.txt", "Übersicht über.txt"], "elsewhere: {:?}", m.elsewhere);
    f.take_all(&mut m, Side::Yours);
    assert_eq!(f.commit(&m), Ok(f.pushed("feat")));
}

#[test]
fn lines_of_the_files_own_that_look_like_markers_arent_taken_for_them() {
    // A seven-letter Markdown title, underlined, changed on both sides.
    let f = Fixture::new(&[(
        "README.md",
        Some("Welcome\n=======\n\nold\n"),
        Some("Ourname\n=======\n\nours\n"),
        Some("Another\n=======\n\ntheirs\n"),
    )]);
    let m = f.begin();
    let wrong = m.files.iter().flat_map(|f| &f.conflicts).find(|c| c.hunk.ours == "Ourname\n");
    assert!(wrong.is_none(), "the title's underline was read as the conflict's: {wrong:?}");
    assert!(format!("{:?}", m.elsewhere).contains("README.md"));
}

#[cfg(unix)]
#[test]
fn a_link_is_never_followed() {
    let f = Fixture::new(&[A]);
    let link = |to: &str| std::os::unix::fs::symlink(to, f.target.repo.join("link")).unwrap();
    let unlink = || std::fs::remove_file(f.target.repo.join("link")).unwrap();
    // Both sides point `link` somewhere: ours at a.txt, which conflicts too.
    f.world.git(&f.target.repo, &["checkout", "--quiet", "--ignore-other-worktrees", "feat"]);
    link("a.txt");
    f.world.open(&f.target.repo).commit(gxm_world::fixtures::ANA, f.env().now(), "Link to a", &[]);
    f.world.git(&f.target.repo, &["checkout", "--quiet", "main"]);
    std::fs::remove_file(f.target.repo.join("link")).ok();
    link("clean.txt");
    f.world.open(&f.target.repo).commit(gxm_world::fixtures::ANA, f.env().now(), "Link to clean", &[]);
    f.world.git(&f.target.repo, &["push", "--quiet", "origin", "main"]);
    unlink();
    f.git(&["reset", "--quiet", "--hard", "feat"]);
    let m = f.begin();
    let paths: Vec<&str> = m.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["a.txt"], "the link was read as the file it points to");
}

#[test]
fn opening_never_runs_a_package_manager() {
    let lock = (
        "yarn.lock",
        Some("# yarn lockfile v1\n\na@1:\n  version 1\n"),
        Some("# yarn lockfile v1\n\na@2:\n  version 2\n"),
        Some("# yarn lockfile v1\n\na@3:\n  version 3\n"),
    );
    let f = Fixture::new(&[A, lock]);
    for tool in ["yarn", "npm", "pnpm", "cargo"] {
        f.world.install_tool(tool, "#!/bin/sh\necho \"$0 $*\" >> \"$HOME/ran\"\n");
    }
    let m = f.begin();
    let ran = std::fs::read_to_string(f.env().home.join("ran"));
    assert!(ran.is_err(), "opening ran: {ran:?}");
    assert_eq!(m.total(), 2, "the lockfile's conflict is shown");
}

#[test]
fn a_lockfile_is_written_again_only_when_asked_and_only_the_lockfile() {
    let texts = |head: &str| [1, 2, 3].map(|n| format!("{head}a@{n}:\n  version {n}\n"));
    let (classic, berry) = (texts("# yarn lockfile v1\n\n"), texts("__metadata:\n  version: 8\n\n"));
    let plain = texts("");
    let lock = |path, t: &'static [String; 3]| (path, Some(t[0].as_str()), Some(t[1].as_str()), Some(t[2].as_str()));
    let kept = |t: [String; 3]| -> &'static [String; 3] { Box::leak(Box::new(t)) };
    let (classic, berry, plain) = (kept(classic), kept(berry), kept(plain));
    for (path, texts, version, command) in [
        ("package-lock.json", plain, "", Ok("npm install --package-lock-only --ignore-scripts --no-audit --no-fund")),
        ("web/pnpm-lock.yaml", plain, "", Ok("pnpm install --lockfile-only --ignore-scripts")),
        ("Cargo.lock", plain, "", Ok("cargo update --workspace")),
        ("yarn.lock", berry, "4.5.0", Ok("yarn install --mode=update-lockfile")),
        ("yarn.lock", berry, "1.22.0", Err("the yarn here is 1.22.0, which would install every package")),
        ("yarn.lock", classic, "1.22.0", Err("Yarn 1 can't write it without installing every package")),
    ] {
        let f = Fixture::new(&[lock(path, texts)]);
        let file = path.rsplit('/').next().unwrap();
        for tool in ["yarn", "npm", "pnpm", "cargo"] {
            let said = "echo \"${0##*/} $* scripts=$YARN_ENABLE_SCRIPTS\" >> \"$HOME/ran\"";
            let version = format!("if [ \"$1\" = --version ]; then echo {version}; exit 0; fi");
            f.world.install_tool(tool, &format!("#!/bin/sh\n{version}\n{said}\necho written >> {file}\n"));
        }
        let mut w = Window::open(&f);
        let offer = w.merge().lockfiles[0].how.clone();
        let ran = || std::fs::read_to_string(f.env().home.join("ran")).unwrap_or_default();
        w.send(Event::Rewrite(path.to_owned()));
        match command {
            Ok(command) => {
                assert_eq!(offer.as_deref(), Ok(command), "said first");
                assert_eq!(ran(), format!("{command} scripts=false\n"));
                // From main's, and the person looks it over before it's committed.
                assert_eq!(f.read(path), format!("{}written\n", texts[2]));
                assert!(w.merge().open() == 0 && !w.flow.committable(), "{:?}", w.merge());
                let shown = w.shown().text().to_owned();
                w.send(Event::Resolve(shown));
                w.commit();
            }
            Err(why) => {
                assert_eq!(ran(), "");
                let said = offer.err().unwrap_or_else(|| w.error().to_owned());
                assert!(said.contains(why), "{path}: {said}");
                assert_eq!((w.merge().open(), f.read(path).contains("<<<<<<<")), (1, true), "as it was");
            }
        }
    }
}

#[test]
fn a_lockfile_tool_that_fails_changes_nothing() {
    let lock = ("Cargo.lock", Some("a 1\n"), Some("a 2\n"), Some("a 3\n"));
    let f = Fixture::new(&[lock]);
    f.world.install_tool("cargo", "#!/bin/sh\necho half > Cargo.lock\necho 'no such package' >&2\nexit 101\n");
    let mut w = Window::open(&f);
    let was = f.read("Cargo.lock");
    w.send(Event::Rewrite("Cargo.lock".to_owned()));
    assert_eq!(w.error(), "Cargo.lock wasn't written again: no such package");
    assert_eq!((f.read("Cargo.lock"), w.merge().open()), (was, 1));
}

#[test]
fn whatever_style_git_marks_conflicts_in_both_sides_are_right() {
    for style in ["merge", "diff3", "zdiff3"] {
        let f = Fixture::with(&[A, CLEAN], |git| {
            git(&["config", "merge.conflictStyle", style]);
        });
        let mut w = Window::open(&f);
        let h = &w.shown().hunk;
        assert_eq!((h.ours.as_str(), h.theirs.as_str()), ("ours\n", "theirs\n"), "{style}");
        w.send(Event::Take(Side::Both));
        assert_eq!(f.read("a.txt"), "1\n2\nours\ntheirs\n4\n5\n", "{style}");
        w.commit();
    }
}

#[cfg(unix)]
#[test]
fn a_file_that_can_be_run_still_can() {
    use std::os::unix::fs::PermissionsExt as _;
    let f = Fixture::new(&[A, CLEAN]);
    let run =
        |path: &str| std::fs::set_permissions(f.dir().join(path), std::fs::Permissions::from_mode(0o755)).unwrap();
    // The branch made it executable; main only changed its text.
    run("a.txt");
    f.git(&["commit", "--quiet", "-am", "Run it"]);
    let mut w = Window::open(&f);
    w.take_all(Side::Both);
    // Someone makes another executable meanwhile: that's a change like any other.
    run("clean.txt");
    w.send(Event::Look);
    let c = w.merge().changes[0].clone();
    assert_eq!((c.path.as_str(), c.verb()), ("clean.txt", "edited"));
    w.send(Event::Choose(c, Choice::Leave));
    let commit = w.commit();
    let modes = f.git(&["ls-tree", "--format=%(objectmode) %(path)", &commit]);
    assert_eq!(modes, "100755 a.txt\n100644 clean.txt\n");
}

#[test]
fn a_conflict_with_no_text_is_settled_in_a_terminal_and_shown_before_its_committed() {
    let f = Fixture::new(&[
        A,
        ("binary", Some("\0base"), Some("\0ours"), Some("\0theirs")),
        ("gone-here", Some("1\n"), None, Some("2\n")),
        ("gone-there", Some("1\n"), Some("2\n"), None),
    ]);
    let mut w = Window::open(&f);
    let said: Vec<(&str, &str)> = w.merge().elsewhere.iter().map(|e| (e.path.as_str(), e.why.as_str())).collect();
    let want = [
        ("binary", "it's a binary file"),
        ("gone-here", "this branch deleted it, main changed it"),
        ("gone-there", "main deleted it, this branch changed it"),
    ];
    assert_eq!(said, want);
    w.take_all(Side::Yours);
    assert!(!w.flow.committable());
    f.git(&["checkout", "--theirs", "binary"]);
    f.git(&["add", "binary", "gone-here"]);
    f.git(&["rm", "--quiet", "gone-there"]);
    w.send(Event::Look);
    assert_eq!(w.merge().elsewhere, []);
    let changes = w.merge().changes.clone();
    assert_eq!(changes.iter().map(|c| c.verb()).collect::<Vec<_>>(), ["resolved"; 3]);
    assert!(!w.flow.committable(), "it's shown first");
    for c in changes {
        assert!(!c.can_leave());
        w.send(Event::Choose(c, Choice::Take));
    }
    let commit = w.commit();
    assert_eq!(f.git(&["show", &format!("{commit}:binary")]), "\0theirs");
    assert_eq!(f.git(&["ls-tree", "--name-only", &commit]), "a.txt\nbinary\ngone-here\n");
}

#[test]
fn a_submodule_is_left_to_a_terminal() {
    let f = Fixture::new(&[A]);
    let repo = &f.target.repo;
    let points = |to: &str| {
        let id = f.world.git(repo, &["rev-parse", to]).trim().to_owned();
        f.world.git(repo, &["update-index", "--add", "--cacheinfo", &format!("160000,{id},sub")]);
        f.world.git(repo, &["commit", "--quiet", "-m", "Point sub"]);
    };
    points("main~1");
    f.world.git(repo, &["push", "--quiet", "origin", "main"]);
    f.git(&["update-index", "--add", "--cacheinfo", &format!("160000,{},sub", f.head())]);
    f.git(&["commit", "--quiet", "-m", "Point sub elsewhere"]);
    std::fs::create_dir_all(f.dir().join("sub")).unwrap();
    let mut w = Window::open(&f);
    let said: Vec<(&str, &str)> = w.merge().elsewhere.iter().map(|e| (e.path.as_str(), e.why.as_str())).collect();
    assert_eq!(said, [("sub", "it's a submodule")]);
    w.send(Event::Abort);
    assert_eq!(w.said.as_deref(), Some("Merge aborted: feat is as it was"));
    assert_eq!(f.git(&["status", "--porcelain"]), "");
}

#[test]
fn what_git_itself_leaves_unlike_the_index_isnt_anyones_change() {
    // Main stored a file with CRLF line endings, then said it should have none.
    let f = Fixture::with(&[A, CLEAN], |git| {
        git(&["config", "core.autocrlf", "false"]);
    });
    let repo = &f.target.repo;
    let crlf = |text: &str| std::fs::write(repo.join("crlf.txt"), text).unwrap();
    crlf("1\r\n2\r\n");
    f.world.git(repo, &["add", "crlf.txt"]);
    std::fs::write(repo.join(".gitattributes"), "*.txt text\n").unwrap();
    f.world.git(repo, &["add", ".gitattributes"]);
    f.world.git(repo, &["commit", "--quiet", "-m", "Line endings"]);
    f.world.git(repo, &["push", "--quiet", "origin", "main"]);
    let mut w = Window::open(&f);
    assert_eq!(w.merge().changes, [], "no one changed crlf.txt");
    w.take_all(Side::Both);
    // Changed by someone, it's shown.
    f.write("crlf.txt", "1\n2\n3\n");
    w.send(Event::Look);
    assert_eq!(w.merge().changes.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(), ["crlf.txt"]);
    f.write("crlf.txt", "1\r\n2\r\n");
    w.send(Event::Look);
    let commit = w.commit();
    let kept = f.git(&["rev-parse", &format!("{commit}:crlf.txt"), "origin/main:crlf.txt"]);
    assert_eq!(kept.lines().next(), kept.lines().nth(1), "as main has it");
}
