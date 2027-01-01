//! Codex owns the sign-in callback and credentials. Relay only opens the authorization URL.
use crate::{app_server::AppServer, runtime};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{env, process::Command, sync::atomic::AtomicBool, time::Duration};

fn open_incognito(url: &str, cancel: Option<&AtomicBool>) -> Result<()> {
    ensure!(
        (url.starts_with("https://auth.openai.com/") || url.starts_with("https://chatgpt.com/"))
            && url.bytes().all(|b| b.is_ascii_graphic()),
        "Unexpected Codex sign-in URL"
    );
    let open = env::var_os("CODEX_RELAY_OPEN_BIN").unwrap_or_else(|| "/usr/bin/open".into());
    // Launch Services only forwards --args to a new instance, even if Chrome is already open.
    let (rc, _) = runtime::capture_with_cancel(
        Command::new(open).args([
            "-n",
            "-b",
            "com.google.Chrome",
            "--args",
            "--incognito",
            "--new-window",
            url,
        ]),
        Duration::from_secs(10),
        cancel,
    )?;
    ensure!(rc == 0, "Could not open Chrome Incognito");
    Ok(())
}

pub fn incognito(
    cmd: &mut Command,
    action: &str,
    name: &str,
    cancel: Option<&AtomicBool>,
) -> Result<()> {
    let device_auth = format!("codex-relay account {action} {name} --device-auth");
    let mut server = AppServer::connect(cmd, "codex-relay", Duration::from_secs(20), cancel)
        .context("Could not start Codex for sign-in")?;
    server.send(json!({
        "jsonrpc":"2.0","id":2,"method":"account/login/start","params":{"type":"chatgpt"}
    }))?;
    let start = loop {
        let msg = server.recv().context("Could not start ChatGPT sign-in")?;
        if msg["id"] == 2 {
            break msg;
        }
    };
    let result = &start["result"];
    ensure!(
        start["error"].is_null() && result["type"] == "chatgpt",
        "Codex could not start ChatGPT sign-in. Try {device_auth}."
    );
    let id = result["loginId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .context("Missing Codex sign-in ID")?;
    let attempt = (|| -> Result<()> {
        let url = result["authUrl"]
            .as_str()
            .context("Missing Codex sign-in URL")?;
        ensure!(!cancel.is_some_and(crate::probe::cancelled), "Cancelled.");
        open_incognito(url, cancel)
            .with_context(|| format!("Chrome Incognito sign-in unavailable. Try {device_auth}."))?;
        if cancel.is_none() {
            eprintln!(
                "Finish signing in to account {name} in Chrome Incognito. Press Ctrl+C to cancel."
            );
        }
        server.set_timeout(Duration::from_secs(600));
        loop {
            let msg = server.recv().context("Codex sign-in interrupted")?;
            if msg["method"] == "account/login/completed" && msg["params"]["loginId"] == id {
                ensure!(
                    msg["params"]["success"] == true,
                    "Sign-in failed for account {name}."
                );
                return Ok(());
            }
        }
    })();
    if attempt.is_err() {
        let _ = server.send(json!({
            "jsonrpc":"2.0","id":3,"method":"account/login/cancel","params":{"loginId":id}
        }));
    }
    attempt
}
