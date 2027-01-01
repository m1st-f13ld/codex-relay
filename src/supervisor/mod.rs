//! Launch the real Codex client on the user's terminal, preserving exit status
//! and leaving the active client in place if local history cannot be read.
mod drain;
mod model;
mod naming;
mod startup;
mod watch;
use crate::{
    App,
    activity::Lease,
    args::{Client, Local},
    folders, history, power, probe,
    profiles::{Profile, label_for},
    runtime::{self, now},
    selection::{self, Request},
    sessions::{self, Conversation},
    ui::{self, Terminal, status::Status},
};
use anyhow::{Context, Result};
use drain::{Drain, Step};
use std::{
    collections::HashMap,
    env,
    io::{self, IsTerminal, Write},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use watch::Watch;

struct ClientExit {
    code: i32,
    unfinished: bool,
    limit: Option<Conversation>,
    missing_request: bool,
    same_chat: bool,
    verified: bool,
    choice: Option<model::Choice>,
}

struct Attempt {
    code: i32,
    hit: bool,
    network: bool,
}

struct Launch<'a> {
    app: &'a App,
    lease: &'a Lease,
    profile: &'a Profile,
    cwd: &'a Path,
    directory: Option<&'a folders::Directory>,
    source: Option<&'a Conversation>,
    native: bool,
    interactive: bool,
    reconnect: bool,
    continuing: bool,
}
impl Launch<'_> {
    fn run(
        &self,
        argv: Vec<String>,
        hud: &mut Status,
        mut naming: naming::Plan,
        requested: Option<model::Requested<'_>>,
    ) -> Result<ClientExit> {
        self.profile.link_config(self.app)?;
        let source = self.source.map(|r| r.id.as_str());
        hud.finish_preparation(self.profile.label())?;
        let mut watch = Watch::begin(
            self.profile,
            self.cwd,
            self.app,
            self.lease,
            self.source,
            self.native,
            self.interactive,
        )?;
        let mut cmd = Command::new(&self.app.binary);
        self.profile.configure(&mut cmd);
        cmd.args(argv).current_dir(self.cwd);
        if self.reconnect {
            cmd.stderr(Stdio::piped());
        }
        let mut delays = probe::network_delays(self.continuing);
        let Attempt { code, hit, .. } = loop {
            let attempt = self.attempt(&mut cmd, hud, &mut watch, &mut naming)?;
            if !attempt.network {
                break attempt;
            }
            watch.check_retry()?;
            let Some(seconds) = delays.next() else {
                eprintln!("Codex could not connect after several attempts. Check your connection.");
                if let Some(id) = source {
                    eprintln!("Resume with codex-relay resume {id}");
                }
                break attempt;
            };
            // Keep the lease, power protection, argv and the exact same
            // continuation snapshot. This is not a second account switch.
            hud.reconnect(seconds)?;
            hud.finish_preparation(self.profile.label())?;
            watch.check_retry()?;
        };
        let missing_request = !watch.saw_user && !watch.switched;
        let mut selection = std::mem::take(&mut watch.selection);
        let continuation = watch.continuation();
        let same_chat =
            missing_request || continuation.is_some() || (self.native && !watch.switched);
        let verified = match requested {
            Some(c) if !self.native && same_chat => selection.verify(c, continuation),
            _ => true,
        };
        Ok(ClientExit {
            code,
            unfinished: watch.work.active(),
            limit: if hit { watch.tracked } else { None },
            missing_request,
            same_chat,
            verified,
            choice: selection.current(),
        })
    }

    fn attempt(
        &self,
        cmd: &mut Command,
        hud: &mut Status,
        watch: &mut Watch<'_>,
        naming: &mut naming::Plan,
    ) -> Result<Attempt> {
        let _handoff = hud.before_client();
        runtime::check()?;
        if self.directory.is_some_and(|dir| !dir.matches(self.cwd)) {
            anyhow::bail!(
                "Project folder changed during startup. Reopen the chat in its current folder."
            )
        }
        let saved = Terminal::save().ok();
        let mut child = cmd.spawn().context("Could not start the Codex CLI")?;
        let mut diagnostics = startup::Diagnostics::new(child.stderr.take());
        let mut hit = false;
        let mut drain = Drain::default();
        let mut interrupted = false;
        let mut watching = true;
        loop {
            let finished = child.try_wait()?.is_some();
            if runtime::signal() != 0 {
                if !finished {
                    runtime::terminate(&mut child, Duration::from_secs(3));
                    interrupted = true;
                }
                break;
            }
            if watching {
                let observation = if self.native && self.source.is_some_and(|s| s.non_interactive) {
                    watch.read(finished)
                } else {
                    watch.poll(finished)
                };
                match observation {
                    Ok(events) => {
                        let step = drain.poll(
                            watch,
                            &events,
                            (!finished).then_some(child.id()),
                            hud,
                            self.profile.label(),
                        );
                        match step {
                            Step::Live => naming.apply(self, watch, finished),
                            Step::Switch => hit = true,
                            Step::Wait(..) | Step::Flush => {}
                        }
                    }
                    Err(_) => {
                        drain.clear_notice(hud, self.profile.label());
                        watching = false;
                        eprintln!(
                            "Relay monitoring stopped. Waiting for the current client to exit."
                        );
                    }
                }
            }
            if hit || finished {
                if !finished {
                    runtime::terminate(&mut child, Duration::from_secs(3));
                    interrupted = true;
                }
                break;
            }
            // Short interruptible waits keep fast commands responsive. A long
            // session walks the local directory at most twice per second.
            for _ in 0..10 {
                if runtime::signal() != 0 || child.try_wait()?.is_some() {
                    break;
                }
                diagnostics.wait(Duration::from_millis(50));
            }
        }
        let code = runtime::code(child.wait()?);
        let connection_error = diagnostics.finish();
        drain.clear_notice(hud, self.profile.label());
        drop(saved);
        if (interrupted || hit && code != 0) && hud.enabled {
            ui::err(ui::RESET);
        }
        runtime::check()?;
        if hit {
            let _ = watch.read(true);
            if watch.work.active() {
                eprintln!(
                    "Command completion is unconfirmed. Check the original work before retrying."
                );
            }
            naming.apply(self, watch, true);
        }
        Ok(Attempt {
            code,
            hit,
            network: connection_error && code == 1 && watching && !hit && !interrupted,
        })
    }
}

pub fn launch(app: &App, local: Local, cli: &Client) -> Result<i32> {
    let mut source = if cli.command == "resume" && !cli.remote() {
        let Some(item) = sessions::request(app, &local, cli)? else {
            return Ok(0);
        };
        Some(item)
    } else {
        None
    };
    let mut cwd = source
        .as_ref()
        .map(|item| item.cwd.clone())
        .or_else(|| cli.cd.clone())
        .unwrap_or(local.folder);
    let mut pin = local.pin;
    let bound = local.bound;
    let exec_id = if bound { cli.bound_session()? } else { None };
    if let Some(owner) = &source
        && !app.config.share_history
    {
        if !pin.is_empty() && pin != owner.account {
            invalid!("Cross-account history is off. Resume with the original account.")
        }
        pin = owner.account.clone();
    }
    let interactive = !matches!(cli.command.as_str(), "exec" | "e" | "review");
    let skip_power = env::var("CODEX_RELAY_SKIP_POWER").as_deref() == Ok("1");
    let auto = app.config.auto_no_sleep && !skip_power;
    // Drop order matters. Restore the display, release our slot, then check
    // whether this was the last client using automatically managed sleep.
    let mut protection = None;
    let lease = Lease::new(&app.locks, auto);
    let mut hud = Status::new(
        interactive,
        cli.keys.contains("--no-alt-screen"),
        app.config.label(&cwd),
    );
    let mut exhausted = HashMap::new();
    let mut previous: Option<String> = None;
    let use_choice = !cli.has_any(&["--oss", "--local-provider", "config:model_provider"]);
    let mut choice = source
        .as_ref()
        .filter(|_| use_choice)
        .and_then(model::Choice::saved);
    let mut live = false;
    let mut pending = cli.requests.first().map_or("", String::as_str);
    let mut images = cli.image_flags.as_slice();
    let local_chat = !cli.remote() && matches!(cli.command.as_str(), "" | "resume");
    let directory = local_chat
        .then(|| folders::Directory::open(&cwd))
        .transpose()?;
    let reconnect =
        hud.enabled && local_chat && use_choice && !cli.has_any(&["--ephemeral", "--worktree"]);
    if local_chat {
        hud.begin();
    }
    loop {
        let started = previous.is_some();
        let preferred = source.as_ref().map_or("", |r| r.account.as_str());
        let request = Request {
            cwd: &cwd,
            bound,
            pin: if started { "" } else { &pin },
            preferred: if started { "" } else { preferred },
            source: source.as_ref().map(|r| r.id.as_str()).or(exec_id),
            exhausted: &exhausted,
            continuing: started,
            reconnect,
        };
        let prepare = || {
            cli.check_transfer()?;
            let item = source.as_ref().context("Missing source conversation")?;
            history::prepare(app, item, !pending.is_empty() || !images.is_empty())
        };
        let mut draft = None;
        let Some(chosen) = selection::choose(app, &lease, &mut hud, request, || {
            let snapshot = prepare()?;
            let long = snapshot.is_long();
            draft = Some(snapshot);
            Ok(long)
        })?
        else {
            return Ok(1);
        };
        // A queued handoff can spend hours waiting for capacity. Rebuild any
        // draft and the lease with the new path before the next client starts.
        if started
            && let Some(dir) = &directory
            && let Some(new) = dir.moved(app, &cwd)?
        {
            drop(draft);
            cwd = new;
            hud.set_project(app.config.label(&cwd));
            if let Some(item) = &mut source {
                item.cwd = cwd.clone();
            }
            continue;
        }
        // The published slot already counts as a protected window. Even
        // a failed history read before start() must release that ownership.
        if !started && !skip_power {
            protection = power::Session::join(&app.locks, auto);
        }
        let profile = &chosen.profile;
        let name = profile.name.as_str();
        let batch = exec_id.and_then(|id| crate::bindings::session(profile, &cwd, id));
        if bound {
            if exec_id.is_some() && batch.is_none() {
                writeln!(
                    io::stdout(),
                    "{}",
                    serde_json::json!({"type":"relay.session_missing"})
                )?;
                return Ok(1);
            }
            writeln!(
                io::stdout(),
                "{}",
                serde_json::json!({"type":"relay.ready","account":name})
            )?;
            io::stdout().flush()?;
        }
        // A profile can hit its limit before it records a prompt. Show the
        // actual switch even when the history still comes from an earlier chat.
        let from = previous.as_deref().unwrap_or(preferred);
        let native = !started && source.is_some() && preferred == name;
        let plan = || naming::Plan::choose(app, cli, source.as_ref(), native);
        let (argv, naming) = if source.is_some() && !native {
            // A previous profile may have shifted while the client was open.
            let catalog = app.catalog()?;
            let destination = label_for(&catalog, name);
            hud.switching(label_for(&catalog, from), destination);
            let (prompt, naming) = hud.during(|| {
                let snapshot = match draft.filter(history::Snapshot::unchanged) {
                    Some(snapshot) => snapshot,
                    None => prepare()?,
                };
                let naming = plan();
                let prompt = snapshot.prompt(pending, started, naming.suggestion());
                Ok((prompt, naming))
            })?;
            if !io::stderr().is_terminal() {
                let owner = label_for(&catalog, preferred);
                eprintln!("New chat from local history  ·  account {owner} → {destination}");
            }
            let mut flags = cli.transfer_flags(
                &cwd,
                live,
                live && choice.as_ref().is_some_and(model::Choice::has_effort),
            );
            flags.extend_from_slice(images);
            if !images.is_empty() {
                // --image accepts multiple paths. Terminate its values
                // before passing the generated prompt as a positional.
                flags.push("--".into());
            }
            flags.push(prompt);
            (flags, naming)
        } else {
            // The owner may have become available while the handoff waited.
            drop(draft);
            let argv = match &source {
                Some(item) => {
                    let mut argv = cli.native_resume(&item.id);
                    if item.original != cwd && cli.cd.is_none() {
                        argv.splice(..0, ["-C".into(), cwd.to_string_lossy().into_owned()]);
                    }
                    argv
                }
                None => cli.argv.clone(),
            };
            (argv, plan())
        };
        if !started
            && auto
            && let Some(protection) = &mut protection
        {
            protection.start(&mut hud, app.config.preauthorize_sleep_restore);
        }
        let client = Launch {
            app,
            lease: &lease,
            profile,
            cwd: &cwd,
            directory: directory.as_ref(),
            source: source.as_ref().or(batch.as_ref()),
            native: native || batch.is_some(),
            interactive,
            reconnect,
            continuing: started,
        };
        let mut argv = cli.with_defaults(argv, &app.config);
        let requested = if use_choice && source.is_some() {
            model::Requested::configure(choice.as_ref(), &mut argv, cli, live)
        } else {
            None
        };
        naming.configure(&mut argv, cli, profile, &cwd);
        let mut result = client.run(argv, &mut hud, naming, requested)?;
        if let Some(dir) = &directory {
            match dir.moved(app, &cwd) {
                Ok(Some(new)) => {
                    cwd = new;
                    hud.set_project(app.config.label(&cwd));
                    for item in source.iter_mut().chain(result.limit.iter_mut()) {
                        item.cwd = cwd.clone();
                    }
                }
                Ok(None) => {}
                Err(e) if result.limit.is_some() => return Err(e),
                Err(e) => eprintln!("{}", ui::clean(&format!("{e:#}"))),
            }
        }
        let Some(saved) = result.limit else {
            // Clear only a completed local full-screen chat, never an error,
            // cancellation, account handoff, inline transcript or batch job.
            if result.code == 0
                && result.verified
                && app.config.clean_exit
                && hud.enabled
                && !cli.remote()
                && !cli.keys.contains("--no-alt-screen")
            {
                ui::clear_viewport();
                if let Some(session) = &mut protection {
                    session.clean_exit = true;
                }
            }
            return Ok(result.code);
        };
        if bound {
            // The caller owns stdin and the response schema. Never turn
            // a failed batch job into an interactive prompt or replay it.
            if !result.unfinished
                && result.code != 0
                && exec_id.is_none_or(|id| id == saved.id)
                && crate::bindings::session(profile, &cwd, &saved.id).is_some()
            {
                crate::bindings::client_limit(app, &cwd, name)?;
                writeln!(
                    io::stdout(),
                    "{}",
                    serde_json::json!({"type":"relay.usage_limit","thread_id":saved.id})
                )?;
            }
            return Ok(result.code);
        }
        if let Some(current) = result.choice.filter(|_| use_choice) {
            choice = Some(current);
            live = true;
        } else if !result.same_chat {
            // A new chat in the TUI must not inherit a different chat's model.
            // An immediate rejection of a continuation keeps any CLI overrides.
            choice = None;
            live = false;
        }
        probe::invalidate(app)?;
        cli.check_transfer()?;
        if !app.config.share_history {
            anyhow::bail!(
                "Usage limit reached. Conversation saved. Use codex-relay resume to return."
            )
        }
        if !result.missing_request {
            pending = "";
            // The attachment now belongs to the recorded message. Reusing
            // its CLI flag would submit it again, possibly after it expired.
            images = &[];
        }
        // An immediately exhausted destination may have written only metadata.
        // Keep the last real source until the continuation itself is recorded.
        if !result.missing_request || native || source.is_none() {
            source = Some(saved);
        }
        previous = Some(name.to_owned());
        let reset = chosen.primary.and_then(|w| w.reset()).unwrap_or(0.);
        exhausted.insert(name.to_owned(), reset.max(now() + 120.));
        if !io::stderr().is_terminal() {
            eprintln!(
                "Usage limit on account {}. Conversation saved.",
                label_for(&app.catalog()?, name)
            );
        }
        hud.after_limit(runtime::env_secs("CODEX_RELAY_GRACE_SEC", 2.));
    }
}
