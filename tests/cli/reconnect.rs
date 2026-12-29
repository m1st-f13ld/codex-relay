//! Exercise the real terminal, supervisor, history and account-selection
//! paths. Only the Codex subprocess and sleep settings are simulated.
use super::*;

const ROUTING: &str = "Error: account/read failed: account/read failed: workspace routing discovery failed (code -32603)";

fn intercept(l: &Lab, before_log: bool, script: &str) {
    let fixture = l.bin.join("codex");
    let marker = if before_log {
        r#"if [[ -e "$HOME/emit-$id" ]]; then"#
    } else {
        r#"exit "${CLIENT_EXIT:-0}""#
    };
    let body = read(&fixture);
    assert!(body.contains(marker));
    executable(
        &fixture,
        &body.replacen(marker, &format!("{script}\n{marker}"), 1),
    );
}

fn fail_first(l: &Lab, id: &str) {
    fail_first_routing(l, id, "failed");
}

fn fail_first_routing(l: &Lab, id: &str, outcome: &str) {
    intercept(
        l,
        true,
        &format!(
            r#"
if [[ $id == {id} && ! -e "$HOME/first-args" ]]; then
  /bin/cp "$HOME/args-$id" "$HOME/first-args"
  print -ru2 -- 'Warning: -c/--config is deprecated for model_reasoning_effort. Save defaults in config.toml.'
  printf '%s' 'Error: account/read failed: account/read failed: workspace ' >&2
  /bin/sleep 0.05
  print -ru2 -- 'routing discovery {outcome} (code -32603)'
  exit 1
fi"#
        ),
    );
}

#[test]
fn routing_failure_on_handoff_reuses_the_lease_prompt_and_transcript() {
    let l = power::setup();
    l.settings(json!({"auto_no_sleep":true,"share_history":true}));
    l.limited(1, SID1);
    l.emit(2, SID2, &[meta(SID2, &l.web), user("Continuation")]);
    fail_first(&l, "2");
    let mut p = Pty::start(&mut power::command(
        &l,
        &["--account", "1", "--no-alt-screen"],
    ));
    let before = p.until("Connection lost");
    assert!(before.contains(ROUTING), "{before}");
    assert_eq!(l.activity("launches"), ["1", "2"]);
    assert_eq!(l.activity("transitions"), ["1"]);
    assert_eq!(l.notes().len(), 1);
    assert_eq!(l.count(), 1);
    let lease = read(l.locks.join(format!("{}.json", p.process.id())));
    let info: Value = serde_json::from_str(&lease).unwrap();
    assert_eq!(info["account"], "2");
    assert_eq!(info["source_session_id"], SID1);
    assert!(info["power_active"].as_bool().unwrap());
    let out = p.finish(0);
    assert_eq!(out.matches("CLIENT 2").count(), 1);
    assert_eq!(l.activity("launches"), ["1", "2", "2"]);
    assert_eq!(l.activity("transitions"), ["1", "0"]);
    assert_eq!(read(l.home.join("first-args")), read(l.home.join("args-2")));
    assert!(l.argv("2").last().unwrap().contains(SID1));
    assert_eq!(l.notes().len(), 1);
    assert_eq!(l.count(), 0);
}

#[test]
fn routing_timeout_during_full_screen_handoff_retries_the_same_continuation() {
    let l = Lab::new();
    l.shared();
    l.limited(1, SID1);
    l.emit(2, SID2, &[meta(SID2, &l.web), user("Continuation")]);
    fail_first_routing(&l, "2", "timed out");
    let out = Pty::start(&mut l.pinned("1", &[])).finish(0);
    assert!(out.contains("workspace routing discovery timed out (code -32603)"));
    assert_eq!(l.activity("launches"), ["1", "2", "2"]);
    assert_eq!(read(l.home.join("first-args")), read(l.home.join("args-2")));
    assert!(l.argv("2").last().unwrap().contains(SID1));
    assert_eq!(l.notes().len(), 1);
    assert_eq!(l.count(), 0);
}

#[test]
fn retry_native_resume_preserves_the_source_and_all_arguments() {
    let l = Lab::new();
    l.shared();
    let path = l.log(2, SID2, "Original", &l.web);
    let initial = read(&path);
    fail_first(&l, "2");
    let out = Pty::start(&mut l.cmd(&[
        "--no-alt-screen",
        "-C",
        ".",
        "resume",
        SID2,
        "-i",
        "photo.jpg",
        "--",
        "one message",
    ]))
    .finish(0);
    assert!(out.contains("Retrying") || out.contains("retrying in"));
    assert_eq!(l.activity("launches"), ["2", "2"]);
    assert_eq!(l.activity("probes"), ["2"]);
    assert_eq!(read(l.home.join("first-args")), read(l.home.join("args-2")));
    assert_eq!(read(path), initial);
    assert!(l.notes().is_empty());
    assert_eq!(l.count(), 0);
}

#[test]
fn lost_connection_during_checks_recovers_before_any_launch() {
    let l = Lab::new();
    l.status(["error", "error", "error"]);
    let mut p = Pty::start(&mut l.cmd(&["--no-alt-screen"]));
    p.until("Connection lost");
    assert!(l.activity("launches").is_empty());
    l.put("probe-3", "ok");
    let out = p.finish(0);
    assert!(out.contains("CLIENT 3") && !out.contains("Wait?"));
    assert_eq!(l.activity("launches"), ["3"]);
    assert_eq!(l.count(), 0);
}

#[test]
fn cancelling_full_screen_reconnect_releases_the_slot_and_restores_the_terminal() {
    let l = power::setup();
    fail_first(&l, "2");
    let mut p = Pty::start(&mut power::command(&l, &["--account", "2", "-C", "."]));
    p.until("reconnecting");
    p.interrupt();
    let out = p.finish(130);
    assert!(out.rsplit_once(EXIT).unwrap().1.contains("Cancelled"));
    assert_eq!(out.matches(ENTER).count(), out.matches(EXIT).count());
    assert_eq!(l.activity("launches"), ["2"]);
    assert_eq!(l.activity("transitions"), ["1", "0"]);
    assert_eq!(l.count(), 0);
}

#[test]
fn late_rollout_during_countdown_prevents_a_repeat() {
    let l = Lab::new();
    fail_first(&l, "1");
    let mut p = Pty::start(&mut l.cmd(&["--no-alt-screen", "one message"]));
    p.until("Connection lost");
    // Even an unfinished record with no decodable user message is enough.
    fs::write(l.rollout(1, SID1), br#"{"type":"session_meta""#).unwrap();
    let out = p.finish(1);
    assert!(out.contains("Stopped reconnecting"));
    assert_eq!(l.activity("launches"), ["1"]);
    assert_eq!(l.count(), 0);
}

#[test]
fn offline_handoff_releases_the_exhausted_profile_and_keeps_its_place() {
    let l = Lab::new();
    l.shared();
    l.limited(1, SID1);
    l.status(["ok", "error", "weekly"]);
    let mut p = Pty::start(&mut l.pinned("1", &["--no-alt-screen"]));
    p.until("Connection lost");
    let lease = read(l.locks.join(format!("{}.json", p.process.id())));
    let info: Value = serde_json::from_str(&lease).unwrap();
    assert_eq!(info["account"], "");
    assert_eq!(info["requested_session_id"], SID1);
    assert!(info["queued_at"].is_number());
    assert!(l.notes().is_empty());
    l.put("probe-2", "ok");
    let out = p.finish(0);
    assert!(out.contains("CLIENT 2") && !out.contains("Wait?"));
    assert_eq!(l.activity("launches"), ["1", "2"]);
    assert_eq!(l.notes().len(), 1);
    assert_eq!(l.count(), 0);
}

#[test]
fn never_resend_a_stale_transcript_when_the_source_changes() {
    let l = Lab::new();
    l.shared();
    l.limited(1, SID1);
    fail_first(&l, "2");
    let mut p = Pty::start(&mut l.pinned("1", &["--no-alt-screen"]));
    p.until("Connection lost");
    let mut source = fs::OpenOptions::new()
        .append(true)
        .open(l.rollout(1, SID1))
        .unwrap();
    writeln!(source, "{}", user("A late correction")).unwrap();
    let out = p.finish(1);
    assert!(out.contains("Stopped reconnecting"));
    assert_eq!(l.activity("launches"), ["1", "2"]);
    assert_eq!(l.notes().len(), 1);
    assert_eq!(l.count(), 0);
}

#[test]
fn never_replay_if_a_chat_was_created_or_a_native_log_changed() {
    for native in [true, false] {
        let l = Lab::new();
        let mut args = vec!["--no-alt-screen"];
        if native {
            l.log(1, SID1, "Original", &l.web);
            l.emit(
                1,
                SID1,
                &[json!({"type":"event_msg","payload":{"type":"task_started"}})],
            );
            args.extend(["resume", SID1]);
        } else {
            l.emit(1, SID1, &[meta(SID1, &l.web), user("already accepted")]);
        }
        intercept(&l, false, &format!("print -ru2 -- '{ROUTING}'\nexit 1"));
        let out = Pty::start(&mut l.cmd(&args)).finish(1);
        assert!(out.contains(ROUTING) && !out.contains("retrying"));
        assert_eq!(l.activity("launches"), ["1"]);
    }
}

#[test]
fn never_retry_batch_remote_or_unrelated_failures() {
    for args in [
        &["exec", "do work"][..],
        &["review", "check work"],
        &["--remote", "unix://"],
        &["--ephemeral", "one message"],
    ] {
        let l = Lab::new();
        fail_first(&l, "1");
        let out = Pty::start(&mut l.cmd(args)).finish(1);
        assert!(out.contains(ROUTING) && !out.contains("retrying"));
        assert_eq!(l.activity("launches"), ["1"]);
    }
    for (script, code) in [
        (format!("print -r -- '{ROUTING}'"), 1),
        (format!("print -ru2 -- '{ROUTING}'"), 0),
        (format!("print -ru2 -- '{ROUTING}'"), 130),
        (
            String::from(
                "print -ru2 -- 'Error: account/read failed: login required (code -32603)'",
            ),
            1,
        ),
    ] {
        let l = Lab::new();
        intercept(&l, true, &format!("{script}\nexit {code}"));
        let out = Pty::start(&mut l.cmd(&["--no-alt-screen"])).finish(code);
        assert!(out.contains("account/read failed") && !out.contains("retrying"));
        assert_eq!(l.activity("launches"), ["1"]);
    }
}

#[test]
fn large_stderr_is_forwarded_without_hanging_or_triggering_a_retry() {
    let l = Lab::new();
    let block = "z".repeat(4096);
    intercept(
        &l,
        true,
        &format!(
            "for i in {{1..64}}; do print -ru2 -- '{block}'; done\nprint -ru2 -- '{ROUTING}'\nexit 1"
        ),
    );
    let out = Pty::start(&mut l.cmd(&["--no-alt-screen"])).finish(1);
    assert_eq!(out.matches(&block).count(), 64);
    assert!(out.contains(ROUTING));
    assert_eq!(l.activity("launches"), ["1"]);
}

#[test]
fn a_replacement_profile_cannot_receive_the_pending_message() {
    let l = Lab::new();
    fail_first(&l, "2");
    let mut p = Pty::start(&mut l.pinned("2", &["--no-alt-screen", "pending"]));
    p.until("Connection lost");
    fs::rename(l.profile(2), l.base.join("previous")).unwrap();
    fs::create_dir(l.profile(2)).unwrap();
    assert!(p.finish(1).contains("Stopped reconnecting"));
    assert_eq!(l.activity("launches"), ["2"]);
    assert_eq!(l.count(), 0);
}
