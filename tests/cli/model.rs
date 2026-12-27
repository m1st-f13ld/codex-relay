use super::*;

fn context(model: &str, effort: &str) -> Value {
    json!({"type":"turn_context","payload":{"turn_id":"t1","model":model,"effort":effort}})
}

fn applied(id: &str, model: &str, effort: &str) -> Value {
    json!({"type":"event_msg","payload":{
        "type":"thread_settings_applied","thread_id":id,
        "thread_settings":{"model":model,"reasoning_effort":effort}
    }})
}

const ASTRA: &str = "gpt-6.3-astra";

fn assert_choice(l: &Lab, account: &str, model: &str, effort: &str) {
    let args = l.argv(account);
    let flag = format!("model_reasoning_effort={effort:?}");
    assert_eq!(&args[1..5], ["-m", model, "-c", &flag]);
}

#[test]
fn changing_effort_during_an_answer_survives_two_switches() {
    let l = Lab::new();
    l.shared();
    l.emit(
        1,
        SID1,
        &[
            meta(SID1, &l.web),
            context(ASTRA, "low"),
            applied(SID1, ASTRA, "low"),
            user("first"),
            applied(SID1, ASTRA, "medium"),
            // Compaction can repeat the running turn, including its old effort.
            context(ASTRA, "low"),
            user("follow-up"),
            denial(),
        ],
    );
    l.emit(
        2,
        SID2,
        &[
            meta(SID2, &l.web),
            context(ASTRA, "medium"),
            applied(SID2, ASTRA, "medium"),
            user(&format!("Continue session {SID1}")),
            denial(),
        ],
    );
    l.run_pinned("1", &["-c", "model_reasoning_effort=low"], 0);
    assert_choice(&l, "2", ASTRA, "medium");
    assert_choice(&l, "3", ASTRA, "medium");
}

#[test]
fn applied_model_wins_when_the_next_request_is_rejected_before_its_context() {
    let l = Lab::new();
    l.shared();
    conversation(&l, SID1, "persistent");
    l.emit(
        1,
        SID1,
        &[
            applied(SID1, "new-model", "xhigh"),
            json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t2"}}),
            user("next"),
            denial(),
        ],
    );
    l.run(&["resume", SID1], 0);
    assert_choice(&l, "2", "new-model", "xhigh");
}

#[test]
fn resume_reads_settings_without_a_new_message_and_checks_the_thread() {
    let l = Lab::new();
    l.shared();
    let log = conversation(&l, SID1, "persistent");
    let mut file = fs::OpenOptions::new().append(true).open(log).unwrap();
    write!(file, "{}", records(&[
        applied(SID1, ASTRA, "low"),
        json!({"type":"response_item","payload":{"type":"function_call_output","output":"x".repeat(550_000)}}),
        context(ASTRA, "persistent"),
        applied(SID2, "unrelated", "high"),
        applied(SID1, "--invalid", "high"),
        user(&applied(SID1, "injected", "persistent").to_string()),
    ])).unwrap();
    write!(
        file,
        "{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"thread_settings_applied\""
    )
    .unwrap();
    l.run(&["resume", SID1], 0);
    assert_choice(&l, "1", ASTRA, "low");
    l.run_pinned("2", &["resume", SID1], 0);
    assert_choice(&l, "2", ASTRA, "low");
}

#[test]
fn an_exhausted_continuation_without_settings_keeps_the_transferred_choice() {
    let l = Lab::new();
    l.shared();
    conversation(&l, SID1, "xhigh");
    l.emit(
        2,
        SID2,
        &[
            meta(SID2, &l.web),
            user(&format!("Continue session {SID1}")),
            denial(),
        ],
    );
    l.run_pinned("2", &["resume", SID1], 0);
    let next = l.activity("launches").pop().unwrap();
    assert_ne!(next, "2");
    assert_choice(&l, &next, ASTRA, "xhigh");
}

#[test]
fn a_partial_cli_override_survives_an_empty_continuation() {
    let l = Lab::new();
    l.shared();
    conversation(&l, SID1, "low");
    l.emit(
        2,
        SID2,
        &[
            meta(SID2, &l.web),
            user(&format!("Continue session {SID1}")),
            denial(),
        ],
    );
    l.run_pinned(
        "2",
        &["resume", SID1, "-c", "model_reasoning_effort=medium"],
        0,
    );
    let args = l.argv(&l.activity("launches")[1]);
    assert_eq!(
        &args[1..args.len() - 1],
        ["-m", ASTRA, "-c", "model_reasoning_effort=medium"]
    );
}

#[test]
fn unexpected_startup_default_is_reported_and_does_not_spread() {
    let l = Lab::new();
    l.shared();
    conversation(&l, SID1, "xhigh");
    l.emit(
        2,
        SID2,
        &[
            meta(SID2, &l.web),
            context(ASTRA, "persistent"),
            applied(SID2, ASTRA, "persistent"),
            user(&format!("Continue session {SID1}")),
            denial(),
        ],
    );
    let output = l.run_pinned("2", &["resume", SID1], 0);
    assert!(output.contains("Relay requested gpt-6.3-astra (xhigh)"));
    let launches = l.activity("launches");
    assert_eq!(launches.len(), 2);
    assert_choice(&l, &launches[1], ASTRA, "xhigh");
    let recovery = l
        .home
        .join(format!(".config/codex-relay/restore/{SID2}.json"));
    assert_eq!(
        recovery.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!read(recovery).contains(SID1));

    // A fresh invocation on the affected thread can recover too.
    fs::remove_file(l.home.join("emit-2")).unwrap();
    l.run_pinned("2", &["resume", SID2], 0);
    assert_choice(&l, "2", ASTRA, "xhigh");
    writeln!(
        fs::OpenOptions::new()
            .append(true)
            .open(l.rollout(2, SID2))
            .unwrap(),
        "{}",
        applied(SID2, ASTRA, "medium")
    )
    .unwrap();
    l.run_pinned("2", &["resume", SID2], 0);
    assert_choice(&l, "2", ASTRA, "medium");
}

#[test]
fn new_choice_after_a_startup_mismatch_beats_the_original_request() {
    let l = Lab::new();
    l.shared();
    conversation(&l, SID1, "low");
    l.emit(
        2,
        SID2,
        &[
            meta(SID2, &l.web),
            applied(SID2, ASTRA, "persistent"),
            context(ASTRA, "persistent"),
            user(&format!("Continue session {SID1}")),
            applied(SID2, "changed", "medium"),
            context(ASTRA, "persistent"),
            denial(),
        ],
    );
    l.run_pinned("2", &["resume", SID1], 0);
    assert_choice(&l, &l.activity("launches")[1], "changed", "medium");
    assert!(!l.home.join(".config/codex-relay/restore").exists());
}

#[test]
fn settings_only_before_the_first_turn_are_scoped_to_the_current_thread() {
    let l = Lab::new();
    l.shared();
    let mut nested = applied(SID1, ASTRA, "medium");
    let settings = nested["payload"]["thread_settings"].take();
    nested["payload"]["thread_settings"] = json!({"collaboration_mode":{"settings":settings}});
    let mut stale = applied(SID1, ASTRA, "persistent");
    stale["timestamp"] = json!("2020-01-01T00:00:00Z");
    l.emit(
        1,
        SID1,
        &[
            meta(SID1, &l.web),
            nested,
            user("request"),
            applied(SID1, ASTRA, "low\nother=true"),
            applied(SID2, ASTRA, "high"),
            stale,
            denial(),
        ],
    );
    l.run_pinned("1", &[], 0);
    assert_choice(&l, "2", ASTRA, "medium");
}

#[test]
fn one_time_effort_still_expires_when_only_settings_and_turn_start_were_logged() {
    let l = Lab::new();
    let path = conversation(&l, SID1, "persistent");
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(file, "{}", applied(SID1, ASTRA, "medium")).unwrap();
    fs::create_dir(l.home.join(".config/codex-relay/next")).unwrap();
    l.put(
        &format!(".config/codex-relay/next/{SID1}.json"),
        r#"{"turn_id":"t1","effort":"low"}"#,
    );
    l.run(&["resume", SID1], 0);
    assert_choice(&l, "1", ASTRA, "low");
    writeln!(
        file,
        "{}",
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t2"}})
    )
    .unwrap();
    l.run(&["resume", SID1], 0);
    assert_choice(&l, "1", ASTRA, "medium");
}

fn conversation(l: &Lab, sid: &str, effort: &str) -> PathBuf {
    let path = l.log(1, sid, "chat", &l.web);
    fs::write(
        &path,
        records(&[
            meta(sid, &l.web),
            user("hello"),
            context("gpt-6.3-astra", effort),
        ]),
    )
    .unwrap();
    path
}

#[test]
fn latest_in_chat_selection_replaces_stale_launch_flags() {
    let l = Lab::new();
    l.shared();
    l.emit(
        1,
        SID1,
        &[
            meta(SID1, &l.web),
            user("first"),
            context("gpt-old", "persistent"),
            user("again"),
            context("gpt-6.3-astra", "low"),
            denial(),
        ],
    );
    l.run_pinned(
        "1",
        &[
            "--model=gpt-old",
            "-c",
            "model_reasoning_effort=persistent",
            "--search",
            "--config=features.test=true",
            "--",
            "first",
        ],
        0,
    );
    let args = l.argv("2");
    assert_eq!(
        &args[1..args.len() - 1],
        [
            "-m",
            "gpt-6.3-astra",
            "-c",
            r#"model_reasoning_effort="low""#,
            "--search",
            "--config=features.test=true"
        ]
    );
    assert!(!args.last().unwrap().contains("model_reasoning_effort"));
    assert!(!read(l.notes().pop().unwrap()).contains("gpt-6.3-astra"));
}

#[test]
fn native_and_new_chat_restore_only_the_requested_conversation() {
    let l = Lab::new();
    l.shared();
    l.put(
        ".codex/config.toml",
        "model_reasoning_effort = \"persistent\"\n",
    );
    let old = read(l.profile(1).join("config.toml"));
    conversation(&l, SID1, "low");
    conversation(&l, SID2, "persistent");
    l.run(&["resume", SID1], 0);
    assert_eq!(
        &l.argv("1")[1..],
        [
            "-m",
            "gpt-6.3-astra",
            "-c",
            r#"model_reasoning_effort="low""#,
            "resume",
            SID1
        ]
    );
    l.run_pinned("2", &["resume", SID2], 0);
    assert_eq!(
        &l.argv("2")[1..5],
        [
            "-m",
            "gpt-6.3-astra",
            "-c",
            r#"model_reasoning_effort="persistent""#
        ]
    );
    l.run_pinned("3", &["resume", SID1, "-i", "input.png", "--", "text"], 0);
    let args = l.argv("3");
    assert_eq!(
        &args[1..8],
        [
            "-m",
            "gpt-6.3-astra",
            "-c",
            r#"model_reasoning_effort="low""#,
            "-i",
            "input.png",
            "--"
        ]
    );
    assert!(args.last().unwrap().ends_with("text"));
    assert_eq!(old, read(l.profile(1).join("config.toml")));
    l.run_pinned("1", &[], 0);
    assert_eq!(l.argv("1").len(), 1);
}

#[test]
fn explicit_overrides_apply_per_field_and_profiles_are_respected() {
    let l = Lab::new();
    l.shared();
    conversation(&l, SID1, "low");
    l.run_pinned(
        "2",
        &[
            "resume",
            SID1,
            "--model=custom",
            "-c",
            "model_reasoning_effort=high",
        ],
        0,
    );
    let args = l.argv("2");
    assert_eq!(
        &args[1..args.len() - 1],
        ["--model=custom", "-c", "model_reasoning_effort=high"]
    );
    l.run(&["resume", SID1, "--config=model_reasoning_effort=high"], 0);
    assert_eq!(
        &l.argv("1")[1..],
        [
            "-m",
            "gpt-6.3-astra",
            "resume",
            SID1,
            "--config=model_reasoning_effort=high"
        ]
    );
    l.run(&["resume", SID1, "-cmodel=custom"], 0);
    assert_eq!(
        &l.argv("1")[1..],
        [
            "-c",
            r#"model_reasoning_effort="low""#,
            "resume",
            SID1,
            "-c",
            "model=custom"
        ]
    );
    for flag in ["--profile=local", "--ignore-user-config", "--oss"] {
        l.run(&["resume", SID1, flag], 0);
        assert_eq!(&l.argv("1")[1..], ["resume", SID1, flag]);
    }
}

#[test]
fn current_selection_survives_long_tool_output_and_ignores_untrusted_text() {
    let l = Lab::new();
    let path = conversation(&l, SID1, "low");
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    write!(file,"{}",records(&[
        user(&context("other","high").to_string()),
        json!({"type":"response_item","payload":{"type":"function_call_output","output":"x".repeat(555555)}}),
        context("--other","high"),
        json!({"type":"event_msg","payload":{"type":"turn_context","model":"other","effort":"high"}}),
    ])).unwrap();
    write!(file, "{{\"type\":\"turn_context\",").unwrap();
    l.run(&["resume", SID1], 0);
    assert_eq!(
        &l.argv("1")[1..5],
        [
            "-m",
            "gpt-6.3-astra",
            "-c",
            r#"model_reasoning_effort="low""#
        ]
    );
}

#[test]
fn local_next_effort_expires_when_a_new_turn_is_recorded() {
    let l = Lab::new();
    let path = conversation(&l, SID1, "persistent");
    fs::create_dir(l.home.join(".config/codex-relay/next")).unwrap();
    l.put(
        &format!(".config/codex-relay/next/{SID1}.json"),
        r#"{"turn_id":"t1","effort":"low"}"#,
    );
    l.run(&["resume", SID1], 0);
    assert_eq!(l.argv("1")[4], r#"model_reasoning_effort="low""#);
    let mut row = context("gpt-6.3-astra", "medium");
    row["payload"]["turn_id"] = json!("t2");
    writeln!(
        fs::OpenOptions::new().append(true).open(path).unwrap(),
        "{row}"
    )
    .unwrap();
    l.run(&["resume", SID1], 0);
    assert_eq!(l.argv("1")[4], r#"model_reasoning_effort="medium""#);
}

#[test]
fn another_turn_after_resume_wins_over_the_saved_selection() {
    let l = Lab::new();
    l.shared();
    conversation(&l, SID1, "persistent");
    l.emit(
        1,
        SID1,
        &[user("changed"), context("gpt-6.3-astra", "low"), denial()],
    );
    l.run(
        &[
            "resume",
            SID1,
            "-mold",
            "--config=model_reasoning_effort=high",
            "-c",
            "other=value",
        ],
        0,
    );
    let args = l.argv("2");
    assert_eq!(
        &args[1..args.len() - 1],
        [
            "-m",
            "gpt-6.3-astra",
            "-c",
            r#"model_reasoning_effort="low""#,
            "-c",
            "other=value"
        ]
    );
}

#[test]
fn partial_settings_are_never_merged_with_an_older_model() {
    let l = Lab::new();
    let path = conversation(&l, SID1, "persistent");
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(
        file,
        "{}",
        json!({"type":"turn_context","payload":{"model":"new.model","effort":"high\nother=true"}})
    )
    .unwrap();
    l.run(&["resume", SID1], 0);
    assert_eq!(&l.argv("1")[1..], ["-m", "new.model", "resume", SID1]);
    writeln!(file,"{}",json!({"type":"turn_context","payload":{"collaboration_mode":{"settings":{"model":"gpt-6.3-astra","reasoning_effort":"low"}}}})).unwrap();
    l.run(&["resume", SID1], 0);
    assert_eq!(
        &l.argv("1")[1..5],
        [
            "-m",
            "gpt-6.3-astra",
            "-c",
            r#"model_reasoning_effort="low""#
        ]
    );
}

#[test]
fn explicit_local_provider_keeps_its_original_flags() {
    let l = Lab::new();
    l.shared();
    l.emit(
        1,
        SID1,
        &[
            meta(SID1, &l.web),
            user("test"),
            context("other", "high"),
            denial(),
        ],
    );
    l.run_pinned(
        "1",
        &["--oss", "--model=local", "--local-provider=ollama"],
        0,
    );
    let args = l.argv("2");
    assert_eq!(
        &args[1..args.len() - 1],
        ["--oss", "--model=local", "--local-provider=ollama"]
    );
}

#[test]
fn partial_override_still_checks_the_receiving_client() {
    for (flags, model, effort) in [
        (vec!["-c", "model_reasoning_effort=medium"], ASTRA, "medium"),
        (vec!["--model=custom"], "custom", "low"),
        (
            vec![
                "--config=model='custom'",
                "-c",
                r#"model_reasoning_effort="medium""#,
            ],
            "custom",
            "medium",
        ),
    ] {
        let l = Lab::new();
        l.shared();
        conversation(&l, SID1, "low");
        l.emit(
            2,
            SID2,
            &[
                meta(SID2, &l.web),
                context("fallback", "high"),
                applied(SID2, "fallback", "high"),
                user(&format!("Continue session {SID1}")),
                denial(),
            ],
        );
        let out = l.run_pinned("2", &[&["resume", SID1][..], &flags].concat(), 0);
        assert!(out.contains("Relay requested"), "{out}");
        assert_choice(&l, &l.activity("launches")[1], model, effort);
        fs::remove_file(l.home.join("emit-2")).unwrap();
        l.run_pinned("2", &["resume", SID2], 0);
        assert_choice(&l, "2", model, effort);
    }
}

#[test]
fn a_continuation_from_a_log_without_settings_checks_explicit_flags() {
    for (flags, model, effort) in [
        (vec!["-cmodel_reasoning_effort='low'"], "received", "low"),
        (
            vec!["-mcustom", "--config=model_reasoning_effort=medium"],
            "custom",
            "medium",
        ),
    ] {
        let l = Lab::new();
        l.shared();
        l.log(1, SID1, "Old chat", &l.web);
        l.emit(
            2,
            SID2,
            &[
                meta(SID2, &l.web),
                context("received", "high"),
                user(&format!("Continue session {SID1}")),
                denial(),
            ],
        );
        let out = l.run_pinned("2", &[&["resume", SID1][..], &flags].concat(), 0);
        assert!(out.contains("Relay requested"), "{out}");
        assert_choice(&l, &l.activity("launches")[1], model, effort);
    }
}

#[test]
fn a_later_selection_supersedes_an_explicit_effort_after_a_mismatch() {
    let l = Lab::new();
    l.shared();
    conversation(&l, SID1, "low");
    l.emit(
        2,
        SID2,
        &[
            meta(SID2, &l.web),
            context("fallback", "high"),
            user(&format!("Continue session {SID1}")),
            applied(SID2, "changed", "xhigh"),
            denial(),
        ],
    );
    let out = l.run_pinned(
        "2",
        &["resume", SID1, "-c", "model_reasoning_effort=medium"],
        0,
    );
    assert!(out.contains("Relay requested"), "{out}");
    assert_choice(&l, &l.activity("launches")[1], "changed", "xhigh");
    assert!(!l.home.join(".config/codex-relay/restore").exists());
}

#[test]
fn config_profiles_and_providers_do_not_force_a_recovery_choice() {
    for option in [
        "-pwork",
        "--ignore-user-config",
        "--oss",
        "--config=model_provider=custom",
    ] {
        let l = Lab::new();
        l.shared();
        conversation(&l, SID1, "low");
        l.emit(
            2,
            SID2,
            &[
                meta(SID2, &l.web),
                context("profile-model", "high"),
                user(&format!("Continue session {SID1}")),
            ],
        );
        let out = l.run_pinned("2", &["resume", SID1, option], 0);
        assert!(!out.contains("Relay requested"), "{out}");
        assert!(!l.home.join(".config/codex-relay/restore").exists());
    }
}
