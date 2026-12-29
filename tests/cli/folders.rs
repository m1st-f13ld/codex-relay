use super::*;

fn relocate(l: &Lab, old: &Path, new: &Path, code: i32) -> String {
    run(
        l.cmd(&["--relocate"])
            .arg(old)
            .arg(new)
            .current_dir(&l.home),
        code,
    )
}

#[test]
fn moved_chat_keeps_native_identity_model_and_directory_scope() {
    let l = Lab::new();
    let sub = l.web.join("sub");
    fs::create_dir(&sub).unwrap();
    let log = l.log(2, SID1, "Studio #1", &l.web);
    let old = read(&log)
        + &records(&[json!({"type":"turn_context","payload":{"model":"gpt-6","effort":"high"}})]);
    fs::write(&log, &old).unwrap();
    l.log(3, SID2, "Nested", &sub);
    let new = l.home.join("Projects/New studio");
    fs::rename(&l.web, &new).unwrap();
    assert!(run(l.cmd(&["resume", SID1]).current_dir(&new), 2).contains("--relocate"));
    assert!(relocate(&l, &l.web, &new, 0).contains("— 2."));
    assert!(l.activity("probes").is_empty() && l.activity("launches").is_empty());
    assert_eq!(
        l.base
            .join(".relay-folders/index-v1.json")
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    run(l.cmd(&["resume", "Studio"]).current_dir(&new), 0);
    let name = new.to_str().unwrap();
    assert_eq!(
        l.argv("2"),
        [
            name,
            "-m",
            "gpt-6",
            "-c",
            "model_reasoning_effort=\"high\"",
            "-C",
            name,
            "resume",
            SID1
        ]
    );
    run(l.cmd(&["-C", ".", "resume", SID2]).current_dir(&new), 2);
    run(l.cmd(&["-C", ".", "resume", "--last"]).current_dir(&new), 0);
    assert_eq!(l.argv("2").iter().filter(|s| *s == "-C").count(), 1);
    run(l.cmd(&["resume", "Nested"]).current_dir(&new), 0);
    assert_eq!(Path::new(&l.argv("3")[0]), new.join("sub"));
    assert_eq!(read(&log), old);
    assert!(!l.web.exists());
}

#[test]
fn old_snapshots_keep_their_exact_boundary_across_moves_and_account_switches() {
    let l = Lab::new();
    l.shared();
    let log = l.log(1, SID1, "Studio", &l.web);
    l.run_pinned("2", &["resume", SID1], 0);
    let prompt = l.argv("2").pop().unwrap();
    let first = l.notes().pop().unwrap();
    let bytes = read(&first);
    fs::write(&log, read(&log) + &records(&[user("LATER_BRANCH")])).unwrap();
    fs::write(
        l.rollout(2, SID2),
        records(&[meta(SID2, &l.web), user(&prompt), user("CHILD_REQUEST")]),
    )
    .unwrap();
    let new = l.home.join("Projects/studio");
    let last = l.home.join("Projects/studio 2");
    fs::rename(&l.web, &new).unwrap();
    relocate(&l, &l.web, &new, 0);
    fs::rename(&new, &last).unwrap();
    relocate(&l, &new, &last, 0);
    run(l.pinned("3", &["resume", SID2]).current_dir(&last), 0);
    let note = read(l.notes().into_iter().find(|p| *p != first).unwrap());
    assert!(note.contains(&format!("Рабочая папка — {}", last.display())));
    assert!(note.contains("Sample request") && note.contains("CHILD_REQUEST"));
    assert!(!note.contains("LATER_BRANCH") && !note.contains("История неполная"));
    assert_eq!(read(first), bytes);
}

#[test]
fn reusing_old_or_new_paths_never_redirects_a_chat_to_another_project() {
    let l = Lab::new();
    let new = l.home.join("Projects/relaunch");
    l.log(1, SID1, "Original", &l.web);
    relocate(&l, &l.web, &l.home, 2);
    fs::rename(&l.web, &new).unwrap();
    relocate(&l, &l.web, &new, 0);
    fs::create_dir(&l.web).unwrap();
    l.log(2, SID2, "Other", &l.web);
    l.run(&["resume", "--last"], 0);
    assert_eq!(l.argv("2"), [l.web.to_str().unwrap(), "resume", SID2]);
    l.run(&["resume", SID1], 0);
    assert_eq!(Path::new(&l.argv("1")[0]), new);
    fs::rename(&new, l.home.join("gone")).unwrap();
    fs::create_dir(&new).unwrap();
    l.run(&["resume", SID1], 2);
    assert_eq!(l.activity("launches"), ["2", "1"]);
}

#[test]
fn live_rename_survives_a_limit_with_or_without_cd() {
    for opts in [vec![], vec!["-C", "website"], vec!["--cd=website"]] {
        let l = Lab::new();
        l.shared();
        l.emit(1, SID1, &[meta(SID1, &l.web), user("Initial task")]);
        let new = l.home.join("Projects/renamed");
        let mut cmd = l.pinned("1", &opts);
        if !opts.is_empty() {
            cmd.current_dir(l.home.join("Projects"));
        }
        let child = cmd.env("HOLD", "yes").spawn().unwrap();
        wait_for(|| l.rollout(1, SID1).metadata().is_ok_and(|m| m.len() > 0));
        fs::rename(&l.web, &new).unwrap();
        drain::append(&l, denial());
        l.put("release", "");
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(l.activity("launches"), ["1", "2"]);
        let args = l.argv("2");
        assert_eq!(Path::new(&args[0]), new);
        if !opts.is_empty() {
            assert!(args[1..].iter().any(|a| a.ends_with(new.to_str().unwrap())));
        }
        assert!(!args.iter().any(|a| a.contains(l.web.to_str().unwrap())));
        let note = read(l.notes().pop().unwrap());
        assert!(note.contains("Initial task") && note.contains(new.to_str().unwrap()));
        run(l.cmd(&["resume", "--last"]).current_dir(&new), 0);
        assert_eq!(l.argv("1").last().unwrap(), SID1);
    }
}

#[test]
fn rename_while_checking_the_next_account_rebuilds_the_handoff() {
    let l = Lab::new();
    l.shared();
    l.limited(1, SID1);
    let child = l
        .pinned("1", &["-C", "."])
        .env("PROBE_DELAY", "0.5")
        .spawn()
        .unwrap();
    wait_for(|| l.activity("launches") == ["1"] && l.activity("probes").iter().any(|id| id != "1"));
    let new = l.home.join("Projects/new location");
    fs::rename(&l.web, &new).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(l.activity("launches"), ["1", "2"]);
    assert_eq!(l.notes().len(), 1);
    assert_eq!(Path::new(&l.argv("2")[0]), new);
    assert!(read(&l.notes()[0]).contains(&format!("Рабочая папка — {}", new.display())));
}

#[test]
fn an_old_symlink_cannot_replace_the_project_or_supply_its_images() {
    let l = Lab::new();
    l.shared();
    let path = l.web.join("sample.gif");
    fs::write(&path, b"GIF89a-original").unwrap();
    let mut msg = user("Look at [Image #1]");
    msg["payload"]["item"]["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"local_image","path":path}));
    fs::write(l.rollout(1, SID1), records(&[meta(SID1, &l.web), msg])).unwrap();
    let new = l.home.join("Projects/new");
    fs::rename(&l.web, &new).unwrap();
    relocate(&l, &l.web, &new, 0);
    symlink(l.home.join("Projects/service"), &l.web).unwrap();
    fs::write(path, b"GIF89a-replacement").unwrap();
    run(l.pinned("2", &["resume", SID1]).current_dir(&new), 0);
    assert_eq!(Path::new(&l.argv("2")[0]), new);
    assert_eq!(
        read(l.notes()[0].with_file_name(format!("image-{SID1}-1.gif"))),
        "GIF89a-original"
    );
    l.run(&["-C", ".", "resume", SID1], 2);
}

#[test]
fn relocation_skips_missing_and_redirected_subfolders_and_rejects_live_sources() {
    let l = Lab::new();
    l.log(1, SID1, "Main", &l.web);
    l.log(2, SID2, "Missing", &l.web.join("missing"));
    l.log(3, SID3, "Link", &l.web.join("link"));
    let new = l.home.join("Projects/new");
    let service = l.home.join("Projects/service");
    relocate(&l, &l.web, &service, 2);
    fs::rename(&l.web, &new).unwrap();
    symlink(&service, new.join("link")).unwrap();
    relocate(&l, &l.web, &new, 0);
    for sid in [SID2, SID3] {
        run(l.cmd(&["resume", sid]).current_dir(&new), 2);
    }
    assert!(l.activity("probes").is_empty());
    assert!(l.activity("launches").is_empty());
}

#[test]
fn a_legacy_window_keeps_its_lock_and_displays_the_new_project() {
    let l = Lab::new();
    let new = l.home.join("Projects/studio");
    l.log(2, SID2, "Chat", &l.web);
    let lock = l.lock("2", json!({"session_id":SID2}));
    let lease = read(&lock);
    fs::rename(&l.web, &new).unwrap();
    relocate(&l, &l.web, &new, 0);
    let list = run(l.cmd(&["account", "list"]).current_dir(&new), 0);
    assert!(
        list.contains("studio") && !list.contains("website"),
        "{list}"
    );
    assert!(run(l.cmd(&["resume", SID2]).current_dir(&new), 2).contains("already open"));
    assert_eq!(read(lock), lease);
    assert!(l.activity("launches").is_empty());
}

#[test]
fn relocation_is_offline_and_must_be_a_standalone_command() {
    let l = Lab::new();
    for opts in [
        &["--relocate"][..],
        &["--relocate", "old"],
        &["-C", ".", "--relocate", "old", "."],
        &["--account", "2", "--relocate", "old", "."],
    ] {
        l.run(opts, 2);
    }
    assert_eq!(
        l.run(&["--relocate", "--help"], 0),
        l.run(&["help", "relocate"], 0)
    );
    assert!(l.activity("launches").is_empty() && l.activity("probes").is_empty());
    assert!(!l.base.join(".relay-folders").exists());
}
