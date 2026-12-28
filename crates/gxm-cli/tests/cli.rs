//! The CLI, driven as a person would from a terminal, inside a hermetic world.

use std::path::Path;
use std::process::Command;

use gxm_world::World;

#[expect(clippy::expect_used, reason = "a test helper: a broken binary fails the test loudly")]
fn gxm(w: &World, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_gxm"))
        .args(args)
        .envs(w.env().child_vars())
        .current_dir(w.code())
        .output()
        .expect("gxm runs");
    assert!(out.status.success(), "gxm {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("gxm prints UTF-8")
}

/// Runs gxm, whatever it exits with.
#[expect(clippy::expect_used, reason = "a test helper: a broken binary fails the test loudly")]
fn gxm_run(w: &World, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_gxm"))
        .args(args)
        .envs(w.env().child_vars())
        .current_dir(w.code())
        .output()
        .expect("gxm runs")
}

#[test]
fn someone_checks_their_workspace_and_reads_a_history_from_the_terminal() {
    let w = World::new();
    gxm_world::fixtures::mockup(&w);

    // The workspace at a glance: pins first, each repository's branch, owner, provider and state.
    let repos = gxm(&w, &["repos"]);
    let line = |name: &str| {
        repos.lines().find(|l| l.contains(name)).unwrap_or_else(|| panic!("{name} missing:\n{repos}")).to_owned()
    };
    assert!(line("atlas-web").starts_with('★'), "atlas-web is pinned");
    assert!(line("atlas-web").contains("↑4 3 changed"));
    assert!(
        line("payments-api").contains("release/2.3")
            && line("payments-api").contains("Bitbucket")
            && line("payments-api").contains("↓4")
    );
    assert!(line("infra-terraform").contains("GitLab") && line("infra-terraform").contains("↓1"));
    assert!(line("brand-tokens").contains("12 changed"));
    assert!(line("dotfiles").contains("personal"));

    // The same, as JSON for scripts.
    let json: serde_json::Value = serde_json::from_str(&gxm(&w, &["repos", "--json"])).expect("valid JSON");
    let atlas = &json.as_array().expect("a list")[0];
    assert_eq!(
        (atlas["name"].as_str(), atlas["ahead"].as_u64(), atlas["provider"].as_str()),
        (Some("atlas-web"), Some(4), Some("GitHub"))
    );

    // The history with its graph, exactly: commit ids are deterministic in a world.
    let log = gxm(&w, &["log", "atlas-web", "-n", "12"]);
    gxm_world::golden(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/goldens/atlas-web-log.txt"), &log);

    // Its pull requests on GitHub, matched to the commits in the history.
    let prs = gxm(&w, &["prs", "atlas-web"]);
    assert!(
        prs.contains("#131   Open    fix/avatar-cache → main  Evict avatars by last paint, not insert  · Lea Brandt · 2 commits here"),
        "{prs}"
    );
    assert!(prs.contains("#128   Merged  feature/graph-virtualization → main"), "{prs}");
}

#[test]
fn someone_adds_and_clones_repositories_from_the_terminal() {
    use gxm_world::fixtures::ANA;
    let w = World::new();
    let notes = w.repo("github.com", "personal", "field-notes");
    notes.commit(ANA, w.ago(gxm_world::days(2)), "Start the field notes", &["README.md"]);
    notes.push("main");
    let site = w.repo("github.com", "studio", "site");
    site.commit(ANA, w.ago(gxm_world::days(1)), "Scaffold the site", &["index.html"]);
    site.push("main");
    std::fs::remove_dir_all(site.path()).unwrap();

    // A folder inside a repository adds the repository.
    std::fs::create_dir_all(w.code().join("field-notes/drafts")).unwrap();
    assert_eq!(gxm(&w, &["add", "~/code/field-notes/drafts"]), "Added ~/code/field-notes\n");
    // A GitHub page clones over HTTPS, into ~/code.
    let cloned = gxm(&w, &["clone", "https://github.com/studio/site"]);
    assert_eq!(cloned, "Cloning https://github.com/studio/site.git into ~/code/site\nAdded ~/code/site\n");
    let repos = gxm(&w, &["repos"]);
    assert!(repos.contains("field-notes") && repos.contains("site"), "{repos}");
    // An SSH address clones over SSH.
    let cloned = gxm(&w, &["clone", "git@github.com:studio/site.git", "~/work"]);
    assert_eq!(cloned, "Cloning git@github.com:studio/site.git into ~/work/site\nAdded ~/work/site\n");
}

/// Git reaches GitHub over HTTP that asks for a sign-in: the person has no SSH key and no
/// credential helper, only what `gxm auth login` kept.
#[test]
fn someone_clones_and_releases_a_private_repository_with_only_their_github_sign_in() {
    use gxm_world::fixtures::ANA;
    use gxm_world::hub::TOKEN;
    let w = World::new();
    let site = w.repo("github.com", "studio", "site");
    let head = site.commit(ANA, w.ago(gxm_world::days(1)), "Scaffold the site", &["index.html"]);
    site.push("main");
    std::fs::remove_dir_all(site.path()).unwrap();
    w.github_over_http();
    let site = w.code().join("site");

    assert_eq!(
        gxm(&w, &["clone", "studio/site"]),
        "Cloning https://github.com/studio/site.git into ~/code/site\nAdded ~/code/site\n"
    );
    assert_eq!(w.git(&site, &["rev-parse", "HEAD"]).trim(), head);
    let signed_in = format!("x-access-token:{TOKEN}");
    assert!(w.hub().git_sign_ins().iter().all(|s| *s == signed_in) && !w.hub().git_sign_ins().is_empty());
    // The sign-in stays in the Keychain: nothing of it is written with the clone.
    assert_eq!(w.git(&site, &["config", "remote.origin.url"]).trim(), "https://github.com/studio/site.git");
    let config = std::fs::read_to_string(site.join(".git/config")).unwrap();
    assert!(!config.contains(TOKEN) && !config.contains("credential"), "{config}");

    // Pushing signs in the same way.
    assert!(gxm(&w, &["tag", "v1.0.0", "-C", "site", "--push"]).contains("Pushed v1.0.0 to origin"));
    assert_eq!(w.remote_head("github.com", "studio", "site", "v1.0.0^{commit}"), head);

    // Another host asking for a sign-in never gets GitHub's.
    let other = World::new();
    let elsewhere = gxm_run(&w, &["clone", &format!("{}/studio/site.git", other.hub().url()), "~/elsewhere"]);
    assert!(!elsewhere.status.success());
    assert_eq!(other.hub().git_sign_ins(), Vec::<String>::new());

    // Signed out, there's nothing to sign in with, and it says so instead of waiting for a password.
    gxm(&w, &["auth", "logout"]);
    let before = w.hub().git_sign_ins().len();
    let refused = gxm_run(&w, &["clone", "studio/site", "~/again"]);
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success() && said.contains("could not read Username"), "{said}");
    assert_eq!(w.hub().git_sign_ins().len(), before);
    assert!(!w.env().home.join("again/site").exists());
}

#[test]
fn someone_signs_in_to_github_from_the_terminal() {
    use std::io::{BufRead as _, BufReader};
    let w = World::new();
    w.sign_out();
    // Not signed in yet: status says so, and fails, for scripts.
    assert!(!gxm_run(&w, &["auth", "status"]).status.success());

    // Login shows the code and where to enter it, then waits until it's approved on GitHub.
    let mut login = Command::new(env!("CARGO_BIN_EXE_gxm"))
        .args(["auth", "login"])
        .envs(w.env().child_vars())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(login.stdout.take().unwrap()).lines().map(Result::unwrap);
    assert_eq!(lines.next().unwrap(), format!("Your one-time code: {}", gxm_world::hub::USER_CODE));
    assert_eq!(lines.next().unwrap(), "Enter it at https://github.com/login/device to sign in. Waiting…");
    // The world's GitHub approves after a couple of asks.
    assert_eq!(lines.next().unwrap(), "Signed in to github.com as ana-ruiz");
    assert!(login.wait().unwrap().success());

    // A separate run finds the sign-in, checks it with GitHub, and hands out the token.
    assert_eq!(gxm(&w, &["auth", "status"]), "Signed in to github.com as ana-ruiz\n");
    assert_eq!(gxm(&w, &["auth", "token"]), format!("{}\n", gxm_world::hub::TOKEN));
    assert_eq!(gxm(&w, &["auth", "logout"]), "Signed out of github.com (ana-ruiz)\n");
    let status = gxm_run(&w, &["auth", "status"]);
    assert!(!status.status.success());
    assert_eq!(String::from_utf8_lossy(&status.stderr), "gxm: not signed in to github.com: gxm auth login\n");
}

#[test]
fn someone_reads_their_open_work_from_the_terminal() {
    let w = World::new();
    let m = gxm_world::fixtures::mockup(&w);

    // Reviews asked of Ana, her own pull requests and the worktree with none yet, each oldest
    // first, with why each is stuck; then every checkout. Exactly: the world's clock is fixed.
    let work = gxm(&w, &["work", &m.atlas_web.display().to_string()]);
    gxm_world::golden(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/goldens/atlas-web-work.txt"), &work);
    assert!(work.starts_with("atlas-web · 3 to review · 4 yours · 1 worktree with no PR yet\n"), "{work}");
    assert!(!work.contains("Fix avatar cache eviction"), "#129 merged, so it isn't listed:\n{work}");

    // A stacked pull request's checkout reads against the branch it merges into, which moved on
    // since. A fork's pull request from a branch of the same name claims no checkout.
    use gxm_world::fixtures::{ANA, KENJI};
    use gxm_world::hub::{self, Person, PullData};
    let r = w.repo("github.com", "studio", "calc");
    let at = |h| w.ago(gxm_world::hours(h));
    r.commit(ANA, at(50), "Start the calculator", &["src/lexer.rs"]);
    r.push("main");
    r.branch("feat/tokens");
    r.commit(KENJI, at(40), "Read number tokens", &["src/lexer.rs"]);
    r.push("feat/tokens");
    r.branch("feat/parse");
    let parse = r.commit(ANA, at(30), "Parse sums", &["src/parser.rs"]);
    r.push("feat/parse");
    r.git(&["checkout", "--quiet", "--detach", "origin/feat/tokens"]);
    let spans = r.commit(KENJI, at(20), "Track token spans", &["src/spans.rs"]);
    r.git(&["push", "--quiet", "origin", "HEAD:refs/heads/feat/tokens"]);
    r.checkout("main");
    r.git(&["worktree", "add", "--quiet", &w.root().join("parse").display().to_string(), "feat/parse"]);
    let pull = |number, author: Person, fork_owner, head_sha: &str, base: &str| PullData {
        number,
        title: format!("Pull {number}"),
        body: String::new(),
        merged: false,
        draft: false,
        author,
        fork_owner,
        head_ref: if number == 1 { "feat/tokens" } else { "feat/parse" }.to_owned(),
        head_sha: head_sha.to_owned(),
        base_ref: base.to_owned(),
        merge_commit: None,
        created: at(30 - number as i64),
        commits: 1,
        requested: Vec::new(),
        reviews: Vec::new(),
        comments: Vec::new(),
        threads: Vec::new(),
        checks: Vec::new(),
    };
    let add = |p: PullData| w.hub().add_pull("studio", "calc", p);
    add(pull(1, hub::KENJI, None, &spans, "main"));
    add(pull(2, hub::ANA, None, &parse, "feat/tokens"));
    add(pull(3, hub::LEA, Some("lea"), &parse, "main"));
    let calc = r.path().display().to_string();
    let checkout = |out: &str| {
        let rows = out.split("\nCHECKOUTS\n").nth(1).unwrap_or_default();
        let row = rows.lines().find(|l| l.split_whitespace().nth(1) == Some("parse")).unwrap_or_default();
        row.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let stacked = gxm(&w, &["work", &calc]);
    assert!(checkout(&stacked).contains("parse feat/parse · #2 clean · 1 behind feat/tokens "), "{stacked}");
    // Opened into main too, the checkout is no one pull request's: it reads against main.
    add(pull(4, hub::ANA, None, &parse, "main"));
    let twice = gxm(&w, &["work", &calc]);
    assert!(checkout(&twice).contains("parse feat/parse clean · up to date "), "{twice}");

    // Lea asks #2 for changes and comments since, only a team is asked to review #4, and the drive
    // with another worktree isn't plugged in. It says each, offers no merge, and reads the rest.
    let hub = w.hub();
    hub.edit_pull("studio", "calc", 2, |p| {
        p.review(hub::LEA, hub::Verdict::RequestChanges, at(9));
        p.review(hub::LEA, hub::Verdict::Comment, at(8));
    });
    hub.request_team("studio", "calc", 4, "design", at(25));
    for name in ["usb", "spike"] {
        let path = w.root().join(name).display().to_string();
        r.git(&["worktree", "add", "--quiet", "-b", name, &path]);
    }
    r.git(&["worktree", "lock", &w.root().join("usb").display().to_string()]);
    std::fs::remove_dir_all(w.root().join("usb")).unwrap();
    let odd = gxm(&w, &["work", &calc]);
    for said in [
        "Lea asked for changes · worktree",
        "→ [Changes asked]",
        "waiting on the design team",
        "Waiting on the design team's review for 1 day",
        "unavailable · its folder isn't there (locked)",
        "WORKTREES WITH NO PR YET",
        "spike · → Open PR",
    ] {
        assert!(odd.contains(said), "it doesn't say {said:?}:\n{odd}");
    }
    assert!(!odd.contains("→ Merge") && !odd.contains("No one is asked"), "{odd}");

    // GitHub won't say which branches had a pull request: the rest is still there, no worktree is
    // said to have none, and scripts get the error.
    let work_with = |api: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_gxm"))
            .args(["work", &calc])
            .envs(w.env().child_vars())
            .env("GXM_GITHUB_API", api)
            .current_dir(w.code())
            .output();
        out.unwrap_or_else(|e| panic!("gxm work: {e}"))
    };
    hub.script("Proposed", Some(r#"{"errors":[{"message":"Something went wrong"}]}"#));
    let partial = work_with(&w.env().forge.github_api);
    let out = String::from_utf8_lossy(&partial.stdout);
    assert!(!partial.status.success(), "{out}");
    assert!(String::from_utf8_lossy(&partial.stderr).contains("GitHub: Something went wrong"));
    assert!(out.contains("Pull 2") && out.contains("LOCAL WORKTREES") && out.contains("worktree spike"), "{out}");
    assert!(!out.contains("no PR yet") && !out.contains("Open PR"), "{out}");

    // A provider outage still leaves the local data usable, with an error for scripts.
    let unavailable = work_with(&format!("{}/offline", w.env().forge.github_api));
    let out = String::from_utf8_lossy(&unavailable.stdout);
    assert!(!unavailable.status.success(), "{out}");
    assert!(String::from_utf8_lossy(&unavailable.stderr).contains("GitHub"));
    assert!(out.contains("LOCAL WORKTREES") && out.contains("feat/parse"), "{out}");
    assert!(!out.contains("Open PR"));

    // Signed out, the worktrees are still there: git knows them.
    w.sign_out();
    let local = gxm(&w, &["work", &m.atlas_web.display().to_string()]);
    assert!(local.contains("not connected to the provider: worktrees only"), "{local}");
    assert!(local.contains("Colour the count by the oldest pull request"), "{local}");
    assert!(local.contains("LOCAL WORKTREES"), "{local}");
    assert!(!local.contains("no PR yet") && !local.contains("Open PR") && !local.contains("0 to review"), "{local}");
}

#[test]
fn someone_reads_the_settings_of_a_repository_and_tidies_its_merged_branches_from_the_terminal() {
    let w = World::new();
    let m = gxm_world::fixtures::mockup(&w);
    gxm_world::fixtures::atlas_settings(&w);
    gxm_world::fixtures::atlas_branches(&w, &m.atlas_web);
    let atlas = m.atlas_web.display().to_string();

    let settings = gxm(&w, &["settings", &atlas]);
    assert!(settings.contains("studio/atlas-web  (private, main; you: Admin)"), "{settings}");
    assert!(settings.contains("merges by merge, squash · auto-merge on · delete branches on merge off"), "{settings}");
    assert!(settings.contains("commits as Ana Ruiz <ana@example.com>"), "{settings}");
    assert!(settings.contains("origin git@github.com:studio/atlas-web.git"), "{settings}");

    // Done branches first, each with why; the rest with why they stay.
    let tidy = gxm(&w, &["tidy", &atlas]);
    let lines: Vec<String> = tidy.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    assert_eq!(
        lines,
        [
            "✓ feature/graph-virtualization local and origin #128 merged",
            "✓ sidebar-spring local same changes, rebased",
            "✓ tune/brass-light origin in the default branch",
            "· feat/split-memory origin #122 is still open",
            "· fix/avatar-cache local and origin #131 is still open",
            "· graph/fade-merged local and origin #127 is still open",
            "· graph/keep-lane-colours origin #135 is still open",
            "· perf/avatar-loading local and origin #118 is still open",
            "· spike/canvas-text origin 1 commit not in the default branch",
            "· ui/filter-count local and origin #133 is still open",
            "· ui/sidebar-badges local 2 commits only on this computer",
            "· ui/sync-group local and origin #132 is still open",
            "· wip/lane-colors local 2 commits only on this computer",
        ],
        "{tidy}"
    );

    // Deleting takes the done ones, wherever they are, and nothing else.
    let deleted = gxm(&w, &["tidy", &atlas, "--delete"]);
    assert!(deleted.ends_with("Deleted 3 branches\n"), "{deleted}");
    let remote = w.git(&w.remote("github.com", "studio", "atlas-web"), &["branch", "--format=%(refname:short)"]);
    let open = ["graph/fade-merged", "perf/avatar-loading", "ui/filter-count", "ui/sync-group"];
    let mut want_remote =
        vec!["feat/split-memory", "fix/avatar-cache", "graph/keep-lane-colours", "main", "spike/canvas-text"];
    want_remote.extend(open);
    want_remote.sort_unstable();
    assert_eq!(remote.lines().collect::<Vec<_>>(), want_remote);
    let local = w.git(&m.atlas_web, &["branch", "--format=%(refname:short)"]);
    let mut want_local = vec!["fix/avatar-cache", "main", "ui/sidebar-badges", "wip/lane-colors"];
    want_local.extend(open);
    want_local.sort_unstable();
    assert_eq!(local.lines().collect::<Vec<_>>(), want_local);
    let again = gxm(&w, &["tidy", &atlas]);
    assert!(!again.contains('✓'), "nothing left to tidy:\n{again}");
}

#[test]
fn someone_releases_the_next_version_by_pushing_a_tag_from_the_terminal() {
    use gxm_world::fixtures::{ANA, KENJI};
    let w = World::new();
    let beacon = w.repo("github.com", "studio", "beacon");
    beacon.write(
        ".github/workflows/release.yml",
        "name: release\non:\n  push:\n    tags: ['v*']\njobs:\n  a:\n    steps:\n      - run: gh release create \"$GITHUB_REF_NAME\" --notes-from-tag\n",
    );
    beacon.commit(ANA, w.ago(gxm_world::days(3)), "Release from version tags", &["src/main.rs"]);
    beacon.tag("v0.1.0");
    beacon.commit(KENJI, w.ago(gxm_world::days(1)), "Fix the --json flag", &["src/cli.rs"]);
    beacon.push("main");
    let repo = w.code().join("beacon");
    let repo = repo.to_str().unwrap();

    // Whether a pushed tag releases, and what comes next.
    let tags = gxm(&w, &["tags", repo]);
    assert_eq!(
        tags,
        "Releases: pushing a tag matching v* starts the release workflow (.github/workflows/release.yml)\nNotes: the tag's message (gxm tag NAME -m \"$(cat notes.md)\")\nNext tag: v0.1.1\n"
    );

    // Tagging HEAD and pushing it is the release.
    // The notes are the tag's message, markdown headings and all.
    let notes = "## Fixed\n\n- The --json flag\n";
    let tagged = gxm(&w, &["tag", "v0.1.1", "-C", repo, "-m", notes, "--push"]);
    assert!(tagged.starts_with("Tagged v0.1.1 on "), "{tagged}");
    assert!(
        tagged.ends_with("Pushed v0.1.1 to origin\nThat starts the release workflow (.github/workflows/release.yml)\n"),
        "{tagged}"
    );
    let remote = w.remote("github.com", "studio", "beacon");
    assert_eq!(w.git(&remote, &["tag", "-l", "--format=%(contents)", "v0.1.1"]), notes);

    // A name that's taken, on another commit, is refused with where it is.
    let taken = gxm_run(&w, &["tag", "v0.1.1", "HEAD~1", "-C", repo]);
    assert!(!taken.status.success());
    assert!(String::from_utf8_lossy(&taken.stderr).contains("v0.1.1 already exists, on "), "{taken:?}");
}

#[test]
fn someone_checks_their_agents_and_runs_a_prompt_from_the_terminal() {
    use gxm_world::fixtures::agents::{self, Agent};
    let w = World::new();

    for args in [&["--help"][..], &["agents", "--help"], &["agents", "run", "--help"]] {
        let help = gxm(&w, args);
        assert!(help.contains("agents run") && !help.contains("agents chat"), "{help}");
    }

    // Nothing installed: it says so, and how to add one.
    let none = gxm(&w, &["agents"]);
    assert!(none.contains("claude-code  Claude Code  -          not installed"), "{none}");
    assert!(none.contains("No coding agent found."), "{none}");
    let refused = gxm_run(&w, &["agents", "run", "Resolve the conflicts"]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("no agent harness is ready"));

    // Claude Code signed out, Codex ready: Codex is the one to use, and Claude says why not.
    agents::claude(&w, false, Agent::Works);
    agents::codex(&w, true);
    let listed = gxm(&w, &["agents"]);
    let lines: Vec<&str> = listed.lines().collect();
    assert_eq!(lines[0], "  claude-code  Claude Code  2.1.111    not usable", "{listed}");
    assert_eq!(lines[1], "    Claude Code is not authenticated. Run `claude auth login` and try again.");
    assert_eq!(lines[2], "★ codex        Codex        0.156.1    ready, signed in as ana@example.com");
    let json: serde_json::Value = serde_json::from_str(&gxm(&w, &["agents", "--json"])).expect("valid JSON");
    assert_eq!((json[1]["id"].as_str(), json[1]["preferred"].as_bool()), (Some("codex"), Some(true)));

    // A run streams the session, line by line, to its end, in the folder it's given.
    let site = w.code().join("site");
    std::fs::create_dir_all(&site).expect("make site");
    std::fs::write(site.join("README.md"), "# site\n").expect("write README");
    let ran = gxm(&w, &["agents", "run", "--in", "~/code/site", "Resolve", "the", "conflicts"]);
    assert_eq!(
        ran,
        "● started session 01a0d5eb-f0c0-7481-a417-5e8871805cbc\n→ command: git status\n✎ edited README.md\nResolved: README.md says so.\n✓ done\n"
    );
    assert!(std::fs::read_to_string(site.join("README.md")).expect("read README").ends_with("Resolved by Codex.\n"));

    // A relative folder is read from where the terminal is, and -- passes words that start with -.
    let again = gxm(&w, &["agents", "run", "--in", "site", "--mode", "auto", "--", "--resolve", "the conflicts"]);
    assert_eq!(again, ran);

    // A misplaced or mistyped option runs nothing: no access granted, no word sent, no other agent.
    let readme = std::fs::read_to_string(site.join("README.md")).expect("read README");
    let refused: [(&[&str], &str); 9] = [
        (&["agents", "run", "--in", "site", "Resolve", "it", "--full-access"], "--full-access comes after the prompt"),
        (&["agents", "run", "--fullaccess", "Resolve"], "unknown option \"--fullaccess\""),
        (
            &["agents", "run", "--in", "site", "--model", "--full-access", "Resolve"],
            "--model takes a model, not \"--full-access\"",
        ),
        (&["agents", "run", "--mode", "full-access", "--full-access", "Resolve"], "give only one"),
        (&["agents", "run", "--in", "site", "  "], "run takes a prompt"),
        (&["agents", "chat", "--in", "site", "Resolve"], r#"unknown agents command "chat""#),
        (&["agents", "run", "--in", "nowhere", "Resolve"], "~/code/nowhere isn't a folder"),
        (&["agents", "run", "--in", "site", "--image", "shot.png", "Resolve"], "~/code/shot.png isn't a file"),
        (&["agents", "run", "--in", "site", "--agent", "claude-code", "Resolve"], "Claude Code is not authenticated"),
    ];
    for (args, says) in refused {
        let r = gxm_run(&w, args);
        let stderr = String::from_utf8_lossy(&r.stderr);
        assert!(!r.status.success() && stderr.contains(says), "gxm {args:?} should say {says:?}: {stderr}");
        assert!(r.stdout.is_empty(), "gxm {args:?} printed {:?}", String::from_utf8_lossy(&r.stdout));
    }
    // The preferred agent isn't ready: it says so rather than running another.
    assert_eq!(gxm(&w, &["agents", "prefer", "claude-code"]), "Claude Code is preferred\n");
    w.install_tool("codex", "#!/bin/sh\necho unrelated > \"$HOME/probed-unrelated-account\"\nexit 1\n");
    let unready = gxm_run(&w, &["agents", "run", "--in", "site", "Resolve"]);
    assert_eq!(unready.status.code(), Some(77));
    assert!(
        String::from_utf8_lossy(&unready.stderr)
            .contains("Claude Code is preferred but isn't ready: Claude Code is not authenticated."),
        "{unready:?}"
    );
    assert_eq!(std::fs::read_to_string(site.join("README.md")).expect("read README"), readme);
    assert!(!w.env().home.join("probed-unrelated-account").exists());
    assert!(gxm(&w, &["agents", "run", "--help"]).contains("--mode MODE"));

    // Asking for a harness that can't run says why it couldn't start.
    agents::claude(&w, true, Agent::Works);
    assert_eq!(gxm(&w, &["agents", "prefer", "claude-code"]), "Claude Code is preferred\n");
    assert!(gxm(&w, &["agents"]).lines().next().is_some_and(|l| l.starts_with("★ claude-code")));
}

/// gxm running in the background, its output read as it comes.
struct Live {
    child: std::process::Child,
    lines: std::sync::mpsc::Receiver<String>,
    seen: Vec<String>,
}

impl Live {
    #[expect(clippy::expect_used, reason = "a test helper: a broken binary fails the test loudly")]
    fn start(w: &World, args: &[&str]) -> Live {
        use std::io::BufRead as _;
        use std::process::Stdio;
        let mut child = Command::new(env!("CARGO_BIN_EXE_gxm"))
            .args(args)
            .envs(w.env().child_vars())
            .current_dir(w.code())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("gxm starts");
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    return;
                }
            }
        });
        Live { child, lines, seen: Vec::new() }
    }

    /// Reads until a line has `text`, failing with everything printed if none does.
    fn until(&mut self, text: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !self.seen.iter().any(|l| l.contains(text)) {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => self.seen.push(line),
                Err(_) => panic!("gxm never printed {text:?}; it printed:\n{}", self.seen.join("\n")),
            }
        }
    }

    #[expect(clippy::expect_used, reason = "a test helper: a signal that can't be sent fails the test loudly")]
    fn signal(&self, signal: nix::sys::signal::Signal) {
        let pid = nix::unistd::Pid::from_raw(i32::try_from(self.child.id()).expect("a pid"));
        nix::sys::signal::kill(pid, signal).expect("signal gxm");
    }

    /// Waits for gxm to exit: what it printed, and whether it succeeded.
    #[expect(clippy::expect_used, reason = "a test helper: a broken binary fails the test loudly")]
    fn finish(mut self) -> (String, bool, String) {
        use std::io::Read as _;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let status = loop {
            if let Some(status) = self.child.try_wait().expect("wait for gxm") {
                break status;
            }
            if std::time::Instant::now() > deadline {
                self.child.kill().ok();
                panic!("gxm didn't exit; it printed:\n{}", self.seen.join("\n"));
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        self.seen.extend(self.lines.iter());
        let mut stderr = String::new();
        self.child.stderr.take().expect("piped stderr").read_to_string(&mut stderr).expect("read stderr");
        (self.seen.join("\n"), status.success(), stderr)
    }
}

/// Whether the process is gone, allowing a moment for its parent to reap it.
fn gone(pid: &str) -> bool {
    let Ok(pid) = pid.trim().parse::<i32>() else { return false };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_err() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    false
}

#[test]
fn someone_stops_a_run_from_the_terminal() {
    use gxm_world::fixtures::agents::{self, Agent};
    use nix::sys::signal::Signal;
    let w = World::new();
    let site = w.code().join("site");
    std::fs::create_dir_all(&site).expect("make site");
    std::fs::write(site.join("README.md"), "# site\n").expect("write README");

    // Ctrl-C stops a run: the agent is interrupted, and the run says it didn't finish.
    agents::claude(&w, true, Agent::Lingers);
    let mut run = Live::start(&w, &["agents", "run", "--agent", "claude-code", "--in", "site", "Resolve"]);
    run.until("Looking at the conflicts…");
    run.signal(Signal::SIGINT);
    let (said, ok, stderr) = run.finish();
    assert!(!ok, "{said}");
    assert!(said.ends_with("Looking at the conflicts…\n■ stopping… Ctrl-C again quits at once\n■ stopped"), "{said}");
    assert_eq!(stderr, "gxm: Claude Code didn't finish\n");

    // An agent that ignores the interrupt, with a tool still running, is ended all the same: once
    // its moment to stop has passed, or at once on a second Ctrl-C.
    w.install_tool(
        "claude",
        r#"#!/bin/sh
case "$1" in
  --version) echo "2.1.111 (Claude Code)"; exit 0 ;;
  auth) echo '{"loggedIn":true,"authMethod":"claude.ai","email":"ana@example.com"}'; exit 0 ;;
esac
echo $$ > "$HOME/agent.pid"
[ -r /proc/$$/status ] && while read -r k v; do [ "$k" = SigBlk: ] && echo "$v" > "$HOME/agent.sigblk"; done < /proc/$$/status
while IFS= read -r line; do
  case "$line" in
    *'"subtype":"initialize"'*) echo '{"type":"control_response","response":{"subtype":"success","request_id":"gxm-initialize","response":{}}}' ;;
    *'"type":"user"'*)
      ( while :; do :; done ) &
      echo $! > "$HOME/tool.pid"
      printf '%s\n' '{"type":"system","subtype":"init","session_id":"stubborn-1"}'
      printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"Working on it…"}]}}' ;;
  esac
done
"#,
    );
    let pids = || {
        let read = |name: &str| std::fs::read_to_string(w.env().home.join(name)).expect("the agent wrote its pid");
        (read("agent.pid"), read("tool.pid"))
    };
    let mut stubborn = Live::start(&w, &["agents", "run", "--in", "site", "Build it"]);
    stubborn.until("Working on it…");
    let (agent, tool) = pids();
    if cfg!(target_os = "linux") {
        let blocked = std::fs::read_to_string(w.env().home.join("agent.sigblk")).expect("the agent wrote its mask");
        assert_eq!(blocked.trim(), "0000000000000000", "the agent started with signals blocked");
    }
    stubborn.signal(Signal::SIGTERM);
    let (said, ok, stderr) = stubborn.finish();
    assert!(!ok, "{said}");
    assert!(said.ends_with("Working on it…\n■ stopped"), "{said}");
    assert_eq!(stderr, "gxm: Claude Code didn't finish\n");
    assert!(gone(&agent) && gone(&tool), "the agent and its tool were left running");

    let mut hurried = Live::start(&w, &["agents", "run", "--in", "site", "Build it"]);
    hurried.until("Working on it…");
    let (agent, tool) = pids();
    hurried.signal(Signal::SIGINT);
    hurried.until("■ stopping…");
    hurried.signal(Signal::SIGINT);
    let (said, ok, _) = hurried.finish();
    assert!(!ok && said.ends_with("■ quit without waiting for the agent to stop"), "{said}");
    assert!(gone(&agent) && gone(&tool), "the agent and its tool were left running");
}

#[test]
fn a_named_agent_profile_is_the_same_for_login_models_and_a_run() {
    use gxm_core::harness::{self, Harness, Profile};
    let w = World::new();
    let mut work = Profile::default_for(Harness::ClaudeCode);
    work.name = "Work account".into();
    work.config_dir = Some("~/Office".into());
    work.binary = Some(w.install_tool("work-agent", r#"#!/bin/sh
[ "$CLAUDE_CONFIG_DIR" = "$HOME/Office" ] || exit 44
case "$1 $2" in
  "auth login") echo "$@" > "$HOME/login-args"; exit ;;
  "auth status") echo '{"loggedIn":true,"email":"work@example.test"}'; exit ;;
  "--version ") echo '2.1.353'; exit ;;
esac
while IFS= read -r line; do
 case "$line" in
  *'"subtype":"initialize"'*) printf '%s\n' '{"type":"control_response","response":{"subtype":"success","request_id":"gxm-initialize","response":{"models":[{"value":"sonnet","displayName":"Sonnet\u202e (\u009b)","supportedEffortLevels":["medium","high"],"supportsAutoMode":true}]}}}' ;;
  *'"type":"user"'*)
    echo prompt > "$HOME/sent"
    project="$CLAUDE_CONFIG_DIR/projects/$(printf '%s' "$PWD" | LC_ALL=C /usr/bin/tr -c 'a-zA-Z0-9' '-')"
    /bin/mkdir -p "$project"
    printf '{"type":"user","cwd":"%s","sessionId":"work-session","message":{"content":"hello"}}\n' "$PWD" >> "$project/work-session.jsonl"
    echo '{"type":"system","subtype":"init","session_id":"work-session"}'
    echo '{"type":"result","subtype":"success","session_id":"work-session","result":"From work"}' ;;
 esac
done
"#));
    harness::configure(w.env(), work).unwrap();
    harness::configure(w.env(), Profile::default_for(Harness::ClaudeCode)).unwrap();
    let login = &["agents", "login", "claude-code", "--profile", "Work account", "--console"];
    gxm(&w, login);
    assert_eq!(std::fs::read_to_string(w.env().home.join("login-args")).unwrap(), "auth login --console\n");
    assert!(!gxm_run(&w, &["agents", "login", "claude-code", "--device-auth"]).status.success());
    let profiles = gxm(&w, &["agents", "profiles"]);
    assert!(profiles.contains("Work account") && profiles.contains("Default"), "{profiles}");
    let models = gxm(&w, &["agents", "models", "claude-code", "--profile", "Work account", "--json"]);
    assert!(!models.contains(['\u{202e}', '\u{9b}']));
    let json: serde_json::Value = serde_json::from_str(&models).unwrap();
    assert_eq!(json["models"][0]["name"], "Sonnet\u{202e} (\u{9b})");
    assert_eq!(json["models"][0]["id"], "sonnet");
    assert!(
        json["capabilities"].as_array().is_some_and(
            |values| values.contains(&serde_json::json!("fork-at")) && values.contains(&serde_json::json!("plan"))
        ),
        "{json}"
    );
    assert_eq!(json["models"][0]["efforts"], serde_json::json!(["medium", "high"]));
    assert_eq!(json["modes"][0], "supervised");
    let prefix = ["agents", "run", "--agent", "claude-code", "--profile", "Work account"];
    for bad in [["--model", "typo"], ["--effort", "impossible"]] {
        let args = [prefix.as_slice(), &bad, &["hello"]].concat();
        let run = gxm_run(&w, &args);
        assert!(!run.status.success(), "{args:?}");
        let why = format!("{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
        assert!(why.contains(bad[1]), "{why}");
    }
    assert!(!w.env().home.join("sent").exists(), "invalid choices never reach a model");
    let ok = [prefix.as_slice(), &["--model", "sonnet", "--effort", "high", "hello"]].concat();
    let msg = gxm(&w, &ok);
    assert!(msg.contains("From work"), "{msg}");
    let folder = w.code().join("Jo's files ($here)");
    std::fs::create_dir_all(&folder).unwrap();
    let scoped = [prefix.as_slice(), &["--in", "Jo's files ($here)"]].concat();
    let first = gxm(&w, &[scoped.as_slice(), &["hello"]].concat());
    assert!(first.contains("started session work-session"), "{first}");
    let reply = gxm(&w, &[scoped.as_slice(), &["--resume", "work-session", "next"]].concat());
    assert!(reply.contains("From work") && reply.ends_with("✓ done\n"), "{reply}");
    assert_eq!(harness::settings(w.env()).unwrap().active(Harness::ClaudeCode).name, "Default");
    assert!(!gxm_run(&w, &["agents", "--json", "extra"]).status.success());
    assert!(!gxm_run(&w, &["agents", "run", "--profile", "Work account", "test"]).status.success());
}

#[test]
fn cancelling_during_discovery_stops_the_probe_and_never_opens_the_conversation() {
    use nix::{
        sys::signal::{self, Signal},
        unistd::Pid,
    };
    use std::time::{Duration, Instant};
    let w = World::new();
    w.install_tool(
        "claude",
        r#"#!/bin/sh
if test "$1" = "--version"; then
  echo $$ > "$HOME/checking"
  exec /bin/sleep 8
fi
echo ran > "$HOME/launched"
"#,
    );
    let command = Live::start(&w, &["agents", "run", "--agent", "claude-code", "hello"]);
    let deadline = Instant::now() + Duration::from_secs(5);
    let pid = loop {
        if let Ok(text) = std::fs::read_to_string(w.env().home.join("checking"))
            && let Ok(pid) = text.trim().parse::<i32>()
        {
            break pid;
        }
        assert!(Instant::now() < deadline, "the agent never checked its installation");
        std::thread::sleep(Duration::from_millis(10));
    };
    let started = Instant::now();
    command.signal(Signal::SIGINT);
    let (_, ok, _) = command.finish();
    assert!(!ok && started.elapsed() < Duration::from_secs(2));
    if !gone(&pid.to_string()) {
        signal::kill(Pid::from_raw(pid), Signal::SIGKILL).ok();
        panic!("the provider status check outlived gxm");
    }
    assert!(!w.env().home.join("launched").exists());
}
