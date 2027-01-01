//! Keyboard-driven checks against isolated homes and a real pseudo-terminal.
use super::*;

fn panel(l: &Lab) -> Pty {
    let mut p = Pty::start(&mut l.cmd(&["account", "list"]));
    p.until("Next →");
    p
}

fn clipboard(l: &Lab) -> PathBuf {
    let program = l.bin.join("copy");
    executable(
        &program,
        "#!/bin/zsh -f\n[[ $# == 0 ]] || exit 2\n/bin/cat > \"$HOME/clipboard\"\n",
    );
    program
}

#[test]
fn offline_card_marks_saved_data_and_copies_only_the_selected_address() {
    let l = Lab::new();
    l.put(
        ".config/codex-relay/paid-until.json",
        r#"{"test2@example.org":"2028-05-06"}"#,
    );
    let plain = l.run(&["account", "list"], 0);
    assert!(!plain.contains("@"));
    l.status(["ok", "revoked", "deactivated"]);
    let mut p = Pty::start(
        l.cmd(&["account", "list"])
            .env("CODEX_RELAY_PBCOPY_BIN", clipboard(&l)),
    );
    let first = p.until("Next → 1");
    assert!(first.contains("SIGN IN") && first.contains("DEACTIVATED"));
    assert!(!first.contains("RETRYING") && !first.contains('@'));
    p.key("jE");
    let copied = p.until("Saved email copied");
    assert!(!copied.contains("@"));
    assert_eq!(read(l.home.join("clipboard")), "test2@example.org");
    p.key("\t");
    let side = p.until("~test2@example.org");
    assert!(side.contains("06 May 2028"));
    p.key("\r");
    let card = p.until("Session revoked.");
    for expected in [
        "Added",
        "Last OK",
        "Last known",
        "test2@example.org",
        "plus",
        "account login 2",
    ] {
        assert!(card.contains(expected), "{card}");
    }
    p.key("j");
    let other = p.until("account_deactivated");
    assert!(other.contains("test3@example.org"));
    p.key("q");
    p.finish(0);
    assert!(!read(l.base.join(".relay-cache/profiles.json")).contains('@'));
    assert_eq!(l.activity("probes").len(), 6);
}

#[test]
fn no_identity_does_not_touch_clipboard_and_bad_pastes_do_nothing() {
    let l = Lab::new();
    l.status(["api", "ok", "guest"]);
    let mut p = Pty::start(
        l.cmd(&["account", "list"])
            .env("CODEX_RELAY_PBCOPY_BIN", clipboard(&l)),
    );
    p.until("Next → 2");
    p.key("e");
    p.until("No email available");
    p.key("\x1b[200~jDdYlaeZuq\x1b[201~?");
    let keys = p.until("Account keys");
    assert!(keys.contains("Incognito") && keys.contains("Copy email"));
    p.resize(36, 9);
    p.until("PgUp");
    p.key("\x1b[6~");
    p.until("Account keys");
    p.key("q");
    let text = p.finish(0);
    assert!(text.contains("\x1b[?2004h") && text.contains("\x1b[?2004l"));
    assert!(!l.home.join("clipboard").exists());
    assert!(!l.base.join(".archive").exists() && l.profile(2).exists());
    assert!(l.activity("signins").is_empty());
}

#[test]
fn login_and_add_use_the_right_home_and_return_to_the_panel() {
    let l = Lab::new();
    let history = l.log(3, SID1, "Original", &l.web);
    let saved = read(&history);
    l.run(&["account", "archive", "-f", "2"], 0);
    let mut p = panel(&l);
    p.key("jL");
    p.until("Signed in. Refreshing limits.");
    wait_for(|| l.activity("signins") == ["3"]);
    assert_eq!(&l.argv("3")[1..], ["app-server", "daemon", "restart"]);
    assert_eq!(read(&history), saved);
    p.key("a");
    let added = p.until("Profile added.");
    assert!(added.contains(">  3"), "{added}");
    assert_eq!(l.activity("signins"), ["3", "4"]);
    assert_eq!(
        l.activity("browser")
            .iter()
            .filter(|s| *s == "--incognito")
            .count(),
        2
    );
    assert!(l.profile(4).is_dir());
    p.key("q");
    let out = p.finish(0);
    assert!(!out.contains("state=fixture") && !out.contains("@example.org"));
    assert_eq!(l.count(), 0);
}

#[test]
fn escape_cancels_a_stalled_login_without_losing_the_previous_home() {
    let l = Lab::new();
    let path = l.log(2, SID1, "Private", &l.web);
    let saved = read(&path);
    let mut p = Pty::start(l.cmd(&["account", "list"]).env("LOGIN_MODE", "hold"));
    p.until("Next → 1");
    p.key("jl");
    p.until("Esc cancel");
    wait_for(|| !l.activity("browser").is_empty());
    assert!(
        l.run(&["account", "archive", "-f", "2"], 2)
            .contains("busy")
    );
    p.key("\x1b");
    p.until("Sign-in cancelled.");
    assert_eq!(l.count(), 0);
    assert_eq!(read(path), saved);
    assert!(!l.base.join(".archive").exists());
    p.key("A");
    wait_for(|| l.activity("signins") == ["2", "4"]);
    p.key("\x1b");
    p.until("Sign-in cancelled.");
    assert!(!l.profile(4).exists());
    p.key("Z");
    p.until("Unfinished sign-in");
    p.key("U");
    p.until("Use A in the list");
    p.key("q");
    p.finish(0);
    assert!(!l.profile(4).exists());
    assert_eq!(l.count(), 0);
}

#[test]
fn missing_chrome_does_not_start_a_normal_browser_or_replace_the_profile() {
    let l = Lab::new();
    let path = l.log(2, SID1, "Private", &l.web);
    let saved = read(&path);
    let mut p = Pty::start(l.cmd(&["account", "list"]).env("OPEN_EXIT", "9"));
    p.until("Next → 1");
    p.key("jl");
    p.until("Chrome Incognito sign-in unavailable");
    p.key("q");
    let out = p.finish(0);
    assert!(!out.contains("oauth") && !out.contains("private details"));
    assert_eq!(l.activity("signins"), ["2"]);
    assert_eq!(
        l.activity("browser")
            .iter()
            .filter(|a| *a == "--incognito")
            .count(),
        1
    );
    assert!(l.activity("launches").is_empty());
    assert_eq!(read(path), saved);
}

#[test]
fn busy_default_and_queued_profiles_cannot_be_changed() {
    let l = Lab::new();
    l.lock("2", json!({}));
    l.lock(
        "",
        json!({"pinned_account":"3","reserved_account":"3","queued_at":1}),
    );
    let mut p = panel(&l);
    p.key("d");
    p.until("Account 1 is protected");
    p.key("jL");
    p.until("Account 2 is busy");
    p.key("d");
    p.until("Account 2 is busy");
    p.key("j ");
    p.until("Account 3 is busy or reserved");
    p.key("q");
    p.finish(0);
    assert!(!l.base.join(".archive").exists());
    assert!(l.activity("signins").is_empty());
}

#[test]
fn group_archive_previews_every_home_and_restores_history_to_original_locations() {
    let l = Lab::new();
    fs::create_dir(l.profile(4)).unwrap();
    let a = l.log(2, SID1, "One", &l.web);
    let b = l.log(4, SID2, "Two", &l.web);
    let unchanged = l.log(3, SID3, "Do not move", &l.web);
    let (first, last) = (read(&a), read(&b));
    l.put("probe-2", "revoked");
    l.put("probe-4", "deactivated");
    let mut p = panel(&l);
    p.key("j jj D");
    let preview = p.until_all(&["Archive 2 profiles?", "Account 2", "Account 4", "Y archive"]);
    assert!(preview.contains("Session revoked") && preview.contains("Deactivated"));
    assert!(a.is_file() && b.is_file());
    p.key("\r");
    p.until("Archive cancelled.");
    assert!(a.is_file() && b.is_file());
    p.key("dy");
    let out = p.until("Archived 2.");
    assert!(!out.contains("@example.org"));
    assert!(!l.profile(2).exists() && !l.profile(4).exists() && unchanged.is_file());
    assert_eq!(fs::read_dir(l.base.join(".archive")).unwrap().count(), 2);
    p.key("Z");
    p.until_all(&["Archive", "2 profiles", "Session revoked", "Deactivated"]);
    p.key("U");
    p.until("Restored account");
    p.key("zu");
    p.until("Restored account");
    p.key("q");
    p.finish(0);
    assert_eq!(read(a), first);
    assert_eq!(read(b), last);
    assert!(unchanged.is_file());
    assert_eq!(fs::read_dir(l.base.join(".archive")).unwrap().count(), 0);
    assert_eq!(l.run(&["account", "list"], 0).lines().count(), 5);
}

#[test]
fn one_new_busy_home_blocks_the_entire_confirmed_set() {
    let l = Lab::new();
    let mut p = panel(&l);
    p.key("j j d");
    p.until("Archive 2 profiles?");
    l.lock("3", json!({}));
    p.key("Y");
    p.until("Account 3 is busy.");
    p.key("q");
    p.finish(0);
    assert!(l.profile(2).is_dir() && l.profile(3).is_dir());
    assert!(!l.base.join(".archive").exists());
}

#[test]
fn another_window_cannot_redirect_a_pending_confirmation() {
    let l = Lab::new();
    fs::create_dir(l.profile(4)).unwrap();
    let mut p = panel(&l);
    p.key("jjd");
    p.until("Archive 1 profile?");
    l.run(&["account", "archive", "-f", "2"], 0);
    p.key("y");
    p.until("Accounts changed");
    p.key("q");
    p.finish(0);
    assert!(l.profile(3).is_dir() && l.profile(4).is_dir());
    assert_eq!(fs::read_dir(l.base.join(".archive")).unwrap().count(), 1);
}

#[test]
fn restore_legacy_numeric_and_named_entries_but_skip_links_and_unknown_folders() {
    let l = Lab::new();
    let root = l.base.join(".archive");
    let old = root.join("4-20261218-212015-old111/3");
    let named = root.join("my-work-20261218-211520-old222/my-work");
    for path in [&old, &named] {
        fs::create_dir_all(path).unwrap();
        fs::write(path.join("kept"), "from archive").unwrap();
    }
    fs::create_dir_all(root.join("app-server-daemon/tmp")).unwrap();
    fs::create_dir_all(root.join("1-20261218-212015-bad111/.codex")).unwrap();
    fs::create_dir_all(root.join("6-20261218-212020-bad222/4")).unwrap();
    symlink(old.parent().unwrap(), root.join("4-20261218-212055-link11")).unwrap();
    let linked = root.join("7-20261218-212055-link22");
    fs::create_dir(&linked).unwrap();
    symlink(&l.web, linked.join("6")).unwrap();
    let mut p = panel(&l);
    p.key("z");
    let listing = p.until_all(&[
        "2 profiles   ·   0 unfinished",
        "No reason saved",
        "my-work",
    ]);
    assert!(!listing.contains(".codex") && listing.contains("Key 4"));
    p.key("\r");
    p.until_all(&["18 Dec 2026 21:20:15", "old list number was not saved"]);
    p.key("u");
    p.until("Restored account 4");
    assert_eq!(read(l.profile(4).join("kept")), "from archive");
    p.key("zu");
    p.until("Restored account my-work");
    assert_eq!(read(l.base.join("my-work/kept")), "from archive");
    p.key("q");
    p.finish(0);
    assert!(linked.join("6").is_symlink() && l.web.is_dir());
}

#[test]
fn restore_rejects_an_empty_occupied_destination_and_a_replaced_archive() {
    let l = Lab::new();
    l.put(".codex-accounts/1/original", "keep");
    l.run(&["account", "archive", "-f", "2"], 0);
    let bucket = fs::read_dir(l.base.join(".archive"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::create_dir(l.profile(2)).unwrap();
    let mut p = panel(&l);
    p.key("zu");
    p.until("Original folder is occupied");
    assert!(bucket.join("1/original").is_file());
    assert!(!l.profile(2).join("original").exists());
    fs::rename(bucket.join("1"), bucket.join("original")).unwrap();
    fs::create_dir(bucket.join("1")).unwrap();
    p.key("U");
    p.until("Archive changed");
    p.key("q");
    p.finish(0);
    assert!(bucket.join("original/original").is_file());
}

#[test]
fn archive_remains_reachable_with_no_active_profiles() {
    let l = Lab::new();
    l.settings(json!({"exclude_default":true}));
    l.run(&["account", "archive", "-f", "3"], 0);
    l.run(&["account", "archive", "-f", "2"], 0);
    let mut p = Pty::start(&mut l.cmd(&["account", "list"]));
    p.until("No profiles");
    p.key("j\rZ");
    p.until("2 profiles");
    p.key("u");
    p.until("Restored account 2");
    p.key("q");
    p.finish(0);
    assert_eq!(l.run(&["account", "list"], 0).lines().count(), 2);
}

#[test]
fn stats_count_only_confirmed_handoffs_once_and_exclude_unavailable_capacity() {
    let l = Lab::new();
    l.shared();
    l.limited(1, SID1);
    l.emit(
        2,
        SID2,
        &[
            meta(SID2, &l.web),
            user(&format!("Continue session {SID1}")),
            user("Additional message"),
        ],
    );
    l.run_pinned("1", &[], 0);
    let data = read(l.locks.join(".handoffs"));
    let times: Vec<i64> = serde_json::from_str(&data).unwrap();
    assert_eq!(times.len(), 1);
    assert_eq!(l.count(), 0);
    l.remaining(1, 80, 75, chrono::Local::now().timestamp() + 3600);
    l.remaining(2, 60, 60, 0);
    l.lock("3", json!({}));
    let mut p = panel(&l);
    p.key("S");
    let stats = p.until_all(&["Usage summary", "Handoffs in 24h   1", "Next reset"]);
    for s in [
        "2 ready of 3",
        "1.40 of 2 windows",
        "1.35 of 2 windows",
        "account 1 (5h)",
    ] {
        assert!(stats.contains(s), "{stats}");
    }
    assert!(!stats.contains("@example.org"));
    p.key("q");
    p.finish(0);
}

#[test]
fn a_planned_transfer_without_a_recorded_continuation_is_not_counted() {
    let l = Lab::new();
    l.shared();
    l.limited(1, SID1);
    l.run_pinned("1", &[], 0);
    assert_eq!(l.activity("launches"), ["1", "2"]);
    assert!(!l.locks.join(".handoffs").exists());
}

#[test]
fn explicit_auth_result_survives_a_hung_or_missing_second_reply() {
    let l = Lab::new();
    l.status(["partial", "early", "ok"]);
    let mut p = panel(&l);
    p.key("q");
    let text = p.finish(0);
    assert!(text.matches("SIGN IN").count() >= 2 && !text.contains("RETRYING"));
    assert_eq!(l.activity("probes").len(), 3);
}

#[test]
fn hidden_confirmation_is_inert_and_small_details_show_the_reason_first() {
    let l = Lab::new();
    l.put("probe-2", "revoked");
    let mut p = panel(&l);
    p.resize(47, 12);
    p.key("j\r");
    p.until_all(&["Session revoked.", "PgUp/PgDn scroll"]);
    p.key("\x1b[6~");
    p.until("account login 2");
    p.key("\rd");
    p.until("Archive 1 profile?");
    p.resize(24, 4);
    p.until("Enlarge window");
    p.key("Y");
    p.until("Enlarge window first.");
    assert!(l.profile(2).is_dir());
    p.resize(80, 20);
    p.key("n");
    p.until("Archive cancelled.");
    p.key("q");
    p.finish(0);
    assert!(l.profile(2).is_dir() && !l.base.join(".archive").exists());
}

#[test]
fn escape_interrupts_both_a_pending_reservation_and_a_profile_lock() {
    for selection_lock in [true, false] {
        let l = Lab::new();
        let mut p = panel(&l);
        let guard = if selection_lock {
            File::create(l.locks.join(".select.lock")).unwrap()
        } else {
            File::open(l.profile(2)).unwrap()
        };
        assert_eq!(unsafe { libc::flock(guard.as_raw_fd(), libc::LOCK_SH) }, 0);
        p.key("jL");
        p.until("Esc cancel");
        if !selection_lock {
            wait_for(|| l.count() == 1);
        }
        let before = Instant::now();
        p.key("\x1b");
        p.until("Sign-in cancelled.");
        assert!(before.elapsed() < Duration::from_secs(3));
        assert!(l.activity("signins").is_empty());
        assert_eq!(l.count(), 0);
        drop(guard);
        p.key("q");
        p.finish(0);
    }
}

#[test]
fn escape_interrupts_a_hung_chrome_opener_and_sigint_unwinds_an_add() {
    let l = Lab::new();
    executable(
        &l.bin.join("open"),
        "#!/bin/zsh -f\nprint 'start' >> \"$HOME/opened\"\nexec /bin/sleep 25\n",
    );
    let mut p = panel(&l);
    p.key("jL");
    wait_for(|| l.activity("opened") == ["start"]);
    let before = Instant::now();
    p.key("\x1b");
    p.until("Sign-in cancelled.");
    assert!(before.elapsed() < Duration::from_secs(3));
    assert!(l.profile(2).exists());
    p.key("A");
    wait_for(|| l.activity("opened").len() == 2);
    p.interrupt();
    p.finish(130);
    assert!(!l.profile(4).exists() && l.base.join(".archive").is_dir());
    assert_eq!(l.count(), 0);
}

#[test]
fn same_home_must_not_use_a_previous_identity_after_successful_login() {
    let l = Lab::new();
    l.run(&["account", "list"], 0);
    let card = l.profile(2).join(".relay-card.json");
    assert!(read(&card).contains("test2@example.org"));
    run(
        l.cmd(&["account", "login", "2"])
            .env("LOGIN_MODE", "failed"),
        1,
    );
    assert!(read(&card).contains("test2@example.org"));
    l.run(&["account", "login", "2"], 0);
    assert!(!card.exists());
    l.put("probe-2", "revoked");
    let mut p = Pty::start(
        l.cmd(&["account", "list"])
            .env("CODEX_RELAY_PBCOPY_BIN", clipboard(&l)),
    );
    p.until("Next → 1");
    p.key("je");
    p.until("No email available");
    p.key("q");
    p.finish(0);
    assert!(!l.home.join("clipboard").exists());
}

#[test]
fn abort_group_if_a_daemon_cannot_stop_and_do_not_archive_or_replace_any_profile() {
    let l = Lab::new();
    fs::create_dir_all(l.profile(3).join("app-server-daemon")).unwrap();
    let mut p = Pty::start(l.cmd(&["account", "list"]).env("DAEMON_EXIT", "8"));
    p.until("Next → 1");
    p.key("j j dy");
    p.until("Could not stop the Codex daemon");
    p.key("q");
    p.finish(0);
    assert_eq!(l.activity("launches"), ["3"]);
    assert!(l.profile(2).exists() && l.profile(3).exists() && !l.base.join(".archive").exists());
}

#[test]
fn a_delayed_reply_must_not_write_the_old_email_to_a_replaced_home() {
    let l = Lab::new();
    let child = l
        .cmd(&["account", "list"])
        .env("PROBE_DELAY", "0.6")
        .spawn()
        .unwrap();
    wait_for(|| l.activity("probes").iter().any(|s| s == "2"));
    fs::rename(l.profile(2), l.base.join(".previous")).unwrap();
    fs::create_dir(l.profile(2)).unwrap();
    let card = l.profile(2).join(".relay-card.json");
    let newer = r#"{"email":"new@example.org","plan":"plus","last_success":null}"#;
    fs::write(&card, newer).unwrap();
    fs::set_permissions(&card, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(child.wait_with_output().unwrap().status.success());
    assert_eq!(read(card), newer);
    assert!(!l.base.join(".relay-cache/profiles.json").exists());
}

#[test]
fn a_home_replaced_during_sign_in_keeps_its_card_and_its_daemon() {
    let l = Lab::new();
    executable(
        &l.bin.join("open"),
        r#"#!/bin/zsh -f
print ready > "$HOME/opened"
for i in {1..250}; do
    [[ ! -f "$HOME/release" ]] || exit 0
    /bin/sleep 0.02
done
exit 1
"#,
    );
    let child = l.cmd(&["account", "login", "2"]).spawn().unwrap();
    wait_for(|| l.home.join("opened").exists());
    fs::rename(l.profile(2), l.base.join(".original")).unwrap();
    fs::create_dir(l.profile(2)).unwrap();
    let card = l.profile(2).join(".relay-card.json");
    fs::write(&card, "other card").unwrap();
    l.put("release", "");
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("changed during sign-in"));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("Signed in to account"));
    assert_eq!(read(card), "other card");
    assert!(l.activity("launches").is_empty());
    assert_eq!(l.count(), 0);
}

#[test]
fn actions_keep_the_lists_explicit_accounts_directory() {
    let l = Lab::new();
    let base = l.home.join("second layout");
    let folder = base.join("4");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("chat"), "private").unwrap();
    let mut p =
        Pty::start(&mut l.cmd(&["account", "list", "--accounts-dir", base.to_str().unwrap()]));
    p.until("Next → 1");
    p.key("jL");
    p.until("Signed in. Refreshing limits.");
    assert_eq!(l.activity("signins"), ["5"]);
    p.key("dy");
    p.until("Archived 1.");
    assert!(!folder.exists() && l.profile(2).exists() && !l.base.join(".archive").exists());
    p.key("zu");
    p.until("Restored account 2");
    assert_eq!(read(folder.join("chat")), "private");
    p.key("A");
    p.until("Profile added.");
    p.key("q");
    p.finish(0);
    assert_eq!(l.activity("signins"), ["5", "6"]);
    assert!(base.join("5").is_dir() && !l.base.join("5").exists());
}
