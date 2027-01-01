use super::*;

fn ids(lab: &Lab) -> Vec<String> {
    lab.run(&["account", "list"], 0)
        .lines()
        .skip(1)
        .map(|line| line.split_whitespace().next().unwrap().to_owned())
        .collect()
}

#[test]
fn existing_gaps_close_in_lists_commands_and_new_profiles() {
    let l = Lab::new();
    for id in 4..=20 {
        fs::create_dir(l.profile(id)).unwrap();
    }
    let log = l.log(4, SID1, "Preserved", &l.web);
    let saved = read(&log);
    for id in ["17", "16", "3"] {
        l.run(&["account", "archive", "--force", id], 0);
    }
    assert_eq!(ids(&l), (1..=17).map(|n| n.to_string()).collect::<Vec<_>>());
    for (visible, original) in [
        ("3", "4"),
        ("14", "15"),
        ("15", "18"),
        ("16", "19"),
        ("17", "20"),
    ] {
        l.run(&["account", "login", visible, "status"], 0);
        assert_eq!(&l.argv(original)[1..], ["login", "status"]);
        l.run(&["--account", visible, "mcp", "list"], 0);
        assert_eq!(&l.argv(original)[1..], ["mcp", "list"]);
        l.run_pinned(visible, &["hello"], 0);
        assert_eq!(l.activity("launches").last().unwrap(), original);
    }
    l.run(&["--account=3", "resume", SID1], 0);
    assert_eq!(&l.argv("4")[1..], ["resume", SID1]);
    assert_eq!(read(log), saved);
    l.run_pinned("18", &[], 2);
    l.run(&["account", "login", "20", "status"], 2);
    l.run(&["account", "archive", "--force", "20"], 2);
    assert!(l.profile(20).exists());
    l.run(&["account", "add", "3"], 2);
    l.run(&["account", "add", "20"], 2);
    assert!(
        l.run(&["account", "add", "18"], 0)
            .contains("Signed in to account 18.")
    );
    assert_eq!(l.activity("signins"), ["21"]);
    assert_eq!(ids(&l).last().unwrap(), "18");
    assert!(!l.profile(3).exists() && !l.profile(16).exists() && !l.profile(17).exists());
}

#[test]
fn deleting_by_current_number_preserves_other_homes_and_old_leases() {
    let l = Lab::new();
    fs::create_dir(l.profile(4)).unwrap();
    fs::create_dir(l.base.join("work")).unwrap();
    let original = l.log(3, SID1, "Busy owner", &l.web);
    let lock = l.lock("3", json!({"profile_dir":l.profile(3), "session_id":SID1}));
    assert!(
        l.run(&["account", "archive", "--force", "2"], 0)
            .contains("numbered 2")
    );
    assert_eq!(ids(&l), ["1", "2", "3", "work"]);
    let table = run(l.cmd(&["account", "list"]).env("CODEX_THREAD_ID", SID1), 0);
    let current = table.lines().nth(2).unwrap();
    assert!(
        current.contains("*2") && current.contains("BUSY"),
        "{table}"
    );
    for action in ["login", "archive"] {
        assert!(
            l.run(&["account", action, "2"], 2)
                .contains("Account 2 is busy")
        );
    }
    assert!(l.run(&["nosleep"], 0).contains("tabs: 1 (2)"));
    l.run(&["account", "archive", "--force", "3"], 0);
    assert!(!l.profile(4).exists() && original.is_file());
    fs::remove_file(lock).unwrap();
    l.run(&["account", "login", "2"], 0);
    assert_eq!(l.activity("signins"), ["3"]);
    l.run(&["account", "archive", "--force", "2"], 0);
    assert_eq!(ids(&l), ["1", "work"]);
    l.run(&["account", "add", "2"], 0);
    assert_eq!(ids(&l), ["1", "2", "work"]);
    assert!(!l.profile(2).exists() && !l.profile(3).exists());
    assert!(l.base.join("work").is_dir());
}

#[test]
fn hidden_default_stays_reserved_and_named_profiles_do_not_consume_numbers() {
    let l = Lab::new();
    l.settings(json!({"exclude_default":true}));
    fs::create_dir(l.base.join("2team")).unwrap();
    fs::create_dir(l.base.join("dev")).unwrap();
    fs::create_dir(l.profile(10)).unwrap();
    l.run(&["account", "archive", "-f", "2"], 0);
    assert_eq!(ids(&l), ["2", "3", "2team", "dev"]);
    l.run_pinned("1", &[], 2);
    l.run_pinned("3", &["hello"], 0);
    l.run_pinned("2team", &["ok"], 0);
    assert_eq!(l.activity("launches"), ["10", "2team"]);
    l.run(&["account", "add", "4"], 0);
    assert_eq!(l.activity("signins"), ["11"]);
}

#[test]
fn confirmation_cannot_jump_to_a_different_number_after_another_archive() {
    let l = Lab::new();
    fs::create_dir(l.profile(4)).unwrap();
    let mut p = l
        .cmd(&["account", "archive", "3"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut prompt = [0u8; "Archive profile 3".len()];
    p.stdout.as_mut().unwrap().read_exact(&mut prompt).unwrap();
    l.run(&["account", "archive", "-f", "2"], 0);
    p.stdin.take().unwrap().write_all(b"yes\n").unwrap();
    let output = p.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(l.profile(3).exists() && l.profile(4).exists());
}

#[test]
fn a_workspace_receipt_stays_with_its_original_owner_after_a_shift() {
    let l = Lab::new();
    l.status(["five", "weekly", "ok"]);
    let receipt: Value = serde_json::from_str(&l.run(&["account", "bind"], 0)).unwrap();
    assert_eq!(receipt["account"], "3");
    l.run(&["account", "archive", "-f", "2"], 0);
    assert!(
        l.run(&["account", "archive", "-f", "2"], 2)
            .contains("busy")
    );
    assert_eq!(ids(&l), ["1", "2"]);
    let check: Value = serde_json::from_str(&l.run(&["account", "bind", "3"], 0)).unwrap();
    assert_eq!(receipt, check);
    let result = l.run(&["--bound", "3", "--", "exec", "--json", "-"], 0);
    assert!(result.contains("relay.ready") && result.contains("CLIENT 3"));
    l.run(&["account", "unbind"], 0);
    l.run_pinned("2", &["hello"], 0);
    assert_eq!(l.activity("launches"), ["3", "3"]);
}

#[test]
fn handoff_shows_the_current_numbers_but_opens_the_original_homes() {
    let l = Lab::new();
    l.shared();
    fs::create_dir(l.profile(4)).unwrap();
    l.run(&["account", "archive", "-f", "2"], 0);
    l.put("probe-1", "weekly");
    l.limited(3, SID1);
    let out = l.run_pinned("2", &[], 0);
    assert!(out.contains("Usage limit on account 2."), "{out}");
    assert!(out.contains("account 2 → 3"), "{out}");
    assert_eq!(l.activity("launches"), ["3", "4"]);
    assert!(l.argv("4").last().unwrap().contains(SID1));
}
