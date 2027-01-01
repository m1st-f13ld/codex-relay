//! Query the official CLI over newline-delimited JSON-RPC. Never read auth files.
use crate::{
    App,
    app_server::AppServer,
    profiles::{Profile, card},
    runtime::{self, now},
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    os::unix::fs::MetadataExt,
    path::Path,
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

pub const RETRY_DELAYS: [u64; 4] = [2, 5, 10, 20];

// An automatic handoff already has permission to wait for an account.
// Keep a disconnected terminal alive without spinning on an offline network.
pub fn network_delays(continuing: bool) -> impl Iterator<Item = u64> {
    RETRY_DELAYS
        .into_iter()
        .chain(std::iter::repeat(30).take_while(move |_| continuing))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum State {
    Ok,
    #[serde(rename = "5H LIMIT")]
    HourLimit,
    #[serde(rename = "WEEK LIMIT")]
    WeekLimit,
    Limit,
    #[serde(rename = "NOT LOGGED IN")]
    Login,
    Deactivated,
    #[serde(rename = "API KEY")]
    Api,
    #[default]
    Unknown,
    Network,
    Error,
    Timeout,
    Checking,
    Skipped,
}
impl State {
    pub fn limited(self) -> bool {
        matches!(self, Self::HourLimit | Self::WeekLimit | Self::Limit)
    }
    pub fn retry(self) -> bool {
        matches!(
            self,
            Self::Unknown | Self::Error | Self::Timeout | Self::Network
        )
    }
    fn rpc_error(error: &Value) -> Self {
        let msg = error["message"].as_str().unwrap_or("").to_lowercase();
        if msg.contains("timeout") || msg.contains("timed out") {
            Self::Timeout
        } else if [
            "error sending request",
            "workspace routing discovery failed",
            "connection reset",
            "connection refused",
            "network is unreachable",
            "offline",
        ]
        .iter()
        .any(|pattern| msg.contains(pattern))
        {
            Self::Network
        } else if error["code"] == 401
            || error["data"]["status"] == 401
            || error["data"]["statusCode"] == 401
            || msg.trim() == "401"
            || msg.contains("unauthorized")
            || msg.contains("login required")
            || msg.contains("not authenticated")
            || msg.contains("authentication required")
            || msg.contains("not logged in")
            || msg.contains("sign in again")
        {
            Self::Login
        } else {
            Self::Error
        }
    }
}

/// Only these allowlisted reasons reach the details pane. A numeric RPC error
/// or a generic 401 alone never means an account has been deactivated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SignInIssue {
    Expired,
    Reused,
    Revoked,
    Deactivated,
}

impl SignInIssue {
    fn parse(error: &Value) -> Option<Self> {
        let msg = error["message"]
            .as_str()
            .or_else(|| error.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let code = |name: &str| {
            [
                &error["code"],
                &error["error_code"],
                &error["error"]["code"],
                &error["data"]["code"],
                &error["data"]["error"]["code"],
                &error["data"]["error_code"],
            ]
            .iter()
            .any(|value| value.as_str().is_some_and(|s| s.eq_ignore_ascii_case(name)))
                || msg
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .any(|part| part == name)
        };
        if code("account_deactivated") {
            Some(Self::Deactivated)
        } else if code("token_revoked")
            || code("refresh_token_revoked")
            || msg.contains("refresh token was revoked")
            || msg.contains("refresh token has been revoked")
        {
            Some(Self::Revoked)
        } else if code("refresh_token_reused")
            || msg.contains("refresh token was already used")
            || msg.contains("refresh token has already been used")
        {
            Some(Self::Reused)
        } else if code("refresh_token_expired") || msg.contains("refresh token has expired") {
            Some(Self::Expired)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub used_percent: f64,
    pub resets_at: Option<f64>,
    pub window_duration_mins: Option<f64>,
}
impl Window {
    fn valid(&self) -> bool {
        (0.0..=100.0).contains(&self.used_percent)
            && [self.resets_at, self.window_duration_mins]
                .into_iter()
                .flatten()
                .all(|n| (0.0..=1e15).contains(&n))
    }
    pub fn reset(self) -> Option<f64> {
        self.resets_at.filter(|n| *n > 0. && *n < 253402214400.)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Row {
    #[serde(flatten)]
    pub profile: Profile,
    pub status: State,
    pub primary: Option<Window>,
    pub secondary: Option<Window>,
    #[serde(skip)]
    pub email: String,
    #[serde(skip)]
    pub plan: String,
    #[serde(skip)]
    pub issue: Option<SignInIssue>,
    #[serde(skip)]
    pub remembered: bool,
    #[serde(skip)]
    pub last_success: Option<i64>,
}
impl Row {
    pub fn new(profile: Profile, status: State) -> Self {
        Self {
            profile,
            status,
            primary: None,
            secondary: None,
            email: String::new(),
            plan: "-".into(),
            issue: None,
            remembered: false,
            last_success: None,
        }
    }
    pub fn name(&self) -> &str {
        &self.profile.name
    }
    pub fn verified(&self) -> bool {
        self.status == State::Ok
            && (self.primary.is_some() || self.secondary.is_some())
            && [self.primary, self.secondary]
                .iter()
                .flatten()
                .all(|w| w.valid() && w.used_percent < 100.)
    }
    pub fn reset(&self, local: f64, ts: f64, wait_for_primary: bool) -> Option<f64> {
        let mut at = if local > ts { Some(local) } else { None };
        if !self.status.limited() && self.status != State::Ok {
            return at;
        }
        for (window, state) in [
            (self.primary, State::HourLimit),
            (self.secondary, State::WeekLimit),
        ] {
            if self.status == state
                || window.is_some_and(|w| w.used_percent >= 100.)
                || (wait_for_primary && state == State::HourLimit)
            {
                let when = window?.reset().filter(|n| *n > ts)?;
                at = Some(at.unwrap_or(0.).max(when));
            }
        }
        at
    }
}
pub fn cancelled(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::Relaxed) || runtime::signal() != 0
}

fn rpc(
    binary: &Path,
    profile: &Profile,
    quick: bool,
    cancel: &AtomicBool,
) -> Result<(Value, Value)> {
    let mut cmd = Command::new(binary);
    profile.configure(&mut cmd);
    let timeout = Duration::from_secs(if quick { 5 } else { 12 });
    let mut server = AppServer::connect(&mut cmd, "codex-relay", timeout, Some(cancel))?;
    server.send(json!({
        "jsonrpc":"2.0","id":2,"method":"account/read","params":{"refreshToken":false}
    }))?;
    server.send(json!({
        "jsonrpc":"2.0","id":3,"method":"account/rateLimits/read",
        "params":{"excludeResetCreditDetails":true}
    }))?;
    let mut acc = Value::Null;
    let mut limits = Value::Null;
    while acc.is_null() || limits.is_null() {
        let msg = match server.recv() {
            Ok(msg) => msg,
            // An explicit revocation can arrive several seconds before the
            // other RPC times out. Preserve a conclusive reply in either order.
            Err(_)
                if !cancelled(cancel)
                    && [&acc, &limits]
                        .iter()
                        .any(|reply| SignInIssue::parse(&reply["error"]).is_some()) =>
            {
                break;
            }
            Err(err) => return Err(err),
        };
        if matches!(msg["id"].as_i64(), Some(2 | 3)) && SignInIssue::parse(&msg["error"]).is_some()
        {
            // Allow a paired reply already in flight to supply the identity
            // or a more specific reason, without waiting a full probe timeout.
            server.set_timeout(Duration::from_millis(250));
        }
        match msg["id"].as_i64() {
            Some(2) => acc = msg,
            Some(3) => limits = msg,
            _ => {}
        }
    }
    Ok((acc, limits))
}
fn decode(profile: Profile, account: &Value, limits: &Value) -> Row {
    let mut row = Row::new(profile, State::Unknown);
    let acc = &account["result"]["account"];
    let result = &limits["result"];
    let err = &limits["error"];
    if account["error"].is_null() && acc.is_object() {
        row.email = acc["email"].as_str().unwrap_or("").into();
        row.plan = acc["planType"].as_str().unwrap_or("-").into();
        if acc["type"] == "apiKey" {
            row.plan = "api".into();
            row.status = State::Api;
            return row;
        }
    }
    row.issue = [
        SignInIssue::parse(&account["error"]),
        SignInIssue::parse(err),
    ]
    .into_iter()
    .flatten()
    .max();
    if let Some(issue) = row.issue {
        row.status = if issue == SignInIssue::Deactivated {
            State::Deactivated
        } else {
            State::Login
        };
        return row;
    }
    if !account["error"].is_null() {
        row.status = State::rpc_error(&account["error"]);
        return row;
    }
    if acc.is_null() && account["result"].get("account").is_some() {
        row.status = State::Login;
        return row;
    }
    if !acc.is_object() {
        if !err.is_null() {
            row.status = State::rpc_error(err);
        }
        return row;
    }
    if !err.is_null() {
        row.status = State::rpc_error(err);
        return row;
    }
    let allowed = match result.get("ordinaryUsageAllowed") {
        Some(Value::Bool(allowed)) => Some(*allowed),
        // Older servers omit this field. An explicit null from a newer
        // server means it could not verify ordinary usage for this account.
        None => Some(true),
        Some(Value::Null) => None,
        Some(_) => return row,
    };
    let data = &result["rateLimits"];
    let denied = allowed == Some(false)
        || data["spendControlReached"] == true
        || data["rateLimitReachedType"]
            .as_str()
            .is_some_and(|s| !s.is_empty());
    if let Some(plan) = data["planType"].as_str() {
        row.plan = plan.to_owned();
    }
    let windows = |key: &str| serde_json::from_value::<Option<Window>>(data[key].clone());
    if let (Ok(p), Ok(s)) = (windows("primary"), windows("secondary"))
        && (p.is_some() || s.is_some())
        && [p, s].into_iter().flatten().all(|w| w.valid())
    {
        row.primary = p;
        row.secondary = s;
        row.status = if s.is_some_and(|w| w.used_percent >= 100.) {
            State::WeekLimit
        } else if p.is_some_and(|w| w.used_percent >= 100.) {
            State::HourLimit
        } else if denied {
            State::Limit
        } else if allowed.is_none() {
            State::Unknown
        } else {
            State::Ok
        };
    } else if denied {
        row.status = State::Limit
    }
    row
}
pub fn inspect(binary: &Path, profile: &Profile, quick: bool, cancel: &AtomicBool) -> Row {
    // A retry must never recreate a profile archived while the list was open.
    if cancelled(cancel) || (!profile.is_default && !profile.exists()) {
        return Row::new(profile.clone(), State::Unknown);
    }
    let home = if profile.is_default && !profile.exists() {
        None
    } else {
        match profile.lock_home(false) {
            Ok(guard) => Some(guard),
            Err(_) => return Row::new(profile.clone(), State::Error),
        }
    };
    let mut row = match rpc(binary, profile, quick, cancel) {
        Ok((a, l)) => decode(profile.clone(), &a, &l),
        Err(e) => Row::new(
            profile.clone(),
            if e.to_string() == "timeout" {
                State::Timeout
            } else {
                State::Error
            },
        ),
    };
    if let Some(guard) = home
        && !cancelled(cancel)
    {
        // A different program may have replaced the directory without
        // taking Relay's lock while the RPC was in flight.
        if !profile.same_home(&guard) {
            return Row::new(profile.clone(), State::Unknown);
        }
        card::remember(&mut row);
    }
    row
}

type Signature = (String, std::path::PathBuf, Option<u64>, Option<u64>);
#[derive(Serialize, Deserialize, PartialEq, Eq, Debug)]
pub struct Inventory {
    inventory: Vec<Signature>,
    generation: i64,
}
impl Inventory {
    pub fn get(app: &App, catalog: &[Profile]) -> Self {
        let inventory = catalog
            .iter()
            .map(|p| {
                let m = p.dir.symlink_metadata().ok();
                (
                    p.name.clone(),
                    p.dir.clone(),
                    m.as_ref().map(MetadataExt::dev),
                    m.as_ref().map(MetadataExt::ino),
                )
            })
            .collect();
        let generation = fs::metadata(app.base.join(".relay-cache/generation"))
            .map(|m| {
                m.mtime()
                    .saturating_mul(1_000_000_000)
                    .saturating_add(m.mtime_nsec())
            })
            .unwrap_or(0);
        Self {
            inventory,
            generation,
        }
    }
    pub fn changed(&self, app: &App) -> bool {
        app.catalog()
            .map_or(true, |catalog| Self::get(app, &catalog) != *self)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Cache {
    pub ts: f64,
    #[serde(flatten)]
    source: Inventory,
    pub results: Vec<Row>,
}
pub const CACHE_SECONDS: f64 = 120.;
pub fn hints(app: &App, catalog: &[Profile], inventory: &Inventory) -> Option<Cache> {
    let bytes = runtime::read_small(
        &app.base.join(".relay-cache/profiles.json"),
        4 * 1024 * 1024,
    )
    .ok()?;
    let cache: Cache = serde_json::from_slice(&bytes).ok()?;
    if !(0.0..=CACHE_SECONDS).contains(&(now() - cache.ts))
        || cache.source != *inventory
        || cache.results.len() != catalog.len()
        || cache.results.iter().zip(catalog).any(|(r, p)| {
            r.profile != *p
                || [r.primary, r.secondary]
                    .into_iter()
                    .flatten()
                    .any(|w| !w.valid())
        })
    {
        return None;
    }
    Some(cache)
}
pub fn invalidate(app: &App) -> Result<()> {
    let folder = app.base.join(".relay-cache");
    runtime::write_private(&folder.join("generation"), now().to_string())?;
    runtime::remove(&folder.join("profiles.json"))?;
    Ok(())
}
pub fn cache(app: &App, inventory: &Inventory, rows: &[Row], checked: Instant) -> Result<()> {
    let age = checked.elapsed().as_secs_f64();
    if rows.is_empty() || age > CACHE_SECONDS || inventory.changed(app) {
        return Ok(());
    }
    let mut safe = rows.to_vec();
    for row in &mut safe {
        if row.status.retry() {
            row.status = State::Unknown;
        }
    }
    let bytes = serde_json::to_vec(
        &json!({"ts":now()-age,"inventory":inventory.inventory,"generation":inventory.generation,"results":safe}),
    )?;
    runtime::write_private(&app.base.join(".relay-cache/profiles.json"), bytes)
}

// Never hold up the first check of another profile with a sleeping retry.
#[derive(Clone, Copy, PartialEq)]
pub enum Pass {
    Quick,
    List,
    Retry,
}

/// Keep terminal I/O on the caller's thread. The worker pool only sends complete rows.
pub fn refresh(
    binary: &Path,
    rows: &mut [Row],
    indices: &[usize],
    pass: Pass,
    cancel: &AtomicBool,
    mut progress: impl FnMut(&[Row]),
) {
    let cursor = AtomicUsize::new(0);
    let jobs: Vec<_> = indices
        .iter()
        .map(|&i| (i, rows[i].profile.clone()))
        .collect();
    let parallel = match pass {
        Pass::Quick => 6,
        Pass::List => 4,
        Pass::Retry => 2,
    };
    thread::scope(|scope| {
        let (tx, rx) = mpsc::channel();
        for _ in 0..jobs.len().min(parallel) {
            let (jobs, cursor, tx) = (&jobs, &cursor, tx.clone());
            scope.spawn(move || {
                while !cancelled(cancel) {
                    let Some((i, p)) = jobs.get(cursor.fetch_add(1, Ordering::Relaxed)) else {
                        break;
                    };
                    if tx
                        .send((*i, inspect(binary, p, pass == Pass::Quick, cancel)))
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
        drop(tx);
        for (done, (i, row)) in rx.into_iter().enumerate() {
            rows[i] = row;
            if !cancelled(cancel) && done + 1 < jobs.len() {
                progress(rows);
            }
        }
    });
}
pub fn collect(
    app: &App,
    catalog: &[Profile],
    omit: &HashSet<String>,
    quick: bool,
    cancel: &AtomicBool,
) -> Vec<Row> {
    let stamp = Inventory::get(app, catalog);
    let mut rows: Vec<_> = catalog
        .iter()
        .map(|p| {
            Row::new(
                p.clone(),
                if omit.contains(&p.name) {
                    State::Skipped
                } else {
                    State::Checking
                },
            )
        })
        .collect();
    let indices: Vec<_> = (0..rows.len())
        .filter(|&i| rows[i].status == State::Checking)
        .collect();
    let pass = if quick { Pass::Quick } else { Pass::List };
    refresh(&app.binary, &mut rows, &indices, pass, cancel, |_| {});
    let checked = Instant::now();
    // Piped lists keep a short, bounded retry budget. Launches have their
    // own selection policy and never wait for the browser's backoff.
    if !quick {
        for wait in [500, 1100] {
            let retry: Vec<_> = indices
                .iter()
                .copied()
                .filter(|&i| rows[i].status.retry())
                .collect();
            if retry.is_empty() || cancelled(cancel) {
                break;
            }
            if runtime::pause(Duration::from_millis(wait)).is_err() || stamp.changed(app) {
                break;
            }
            refresh(&app.binary, &mut rows, &retry, Pass::Retry, cancel, |_| {});
        }
    }
    if !cancelled(cancel) {
        let _ = cache(app, &stamp, &rows, checked);
    }
    rows
}

#[cfg(test)]
pub fn sample(name: &str, used: f64, week: f64) -> Row {
    let p = Profile {
        name: name.into(),
        number: None,
        dir: format!("/fake/{name}").into(),
        is_default: name == "1",
    };
    decode(
        p,
        &json!({"result":{"account":{"email":"never-cache@example.org","planType":"standard"}}}),
        &json!({"result":{"rateLimits":{"primary":{"usedPercent":used},"secondary":{"usedPercent":week}}}}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_session_codes_and_messages_are_conclusive_in_either_rpc() {
        let profile = sample("1", 0., 0.).profile;
        let offline = json!({"error":{"message":"authentication failed: connection reset"}});
        for (error, issue) in [
            (
                json!({"code":"account_deactivated"}),
                SignInIssue::Deactivated,
            ),
            (
                json!({"data":{"error_code":"account_deactivated"}}),
                SignInIssue::Deactivated,
            ),
            (
                json!({"message":"HTTP 401 {\"error\":{\"code\":\"token_revoked\"}}"}),
                SignInIssue::Revoked,
            ),
            (
                json!({"data":{"error":{"code":"refresh_token_revoked"}}}),
                SignInIssue::Revoked,
            ),
            (
                json!({"message":"Your refresh token has already been used."}),
                SignInIssue::Reused,
            ),
            (
                json!({"data":{"code":"refresh_token_expired"}}),
                SignInIssue::Expired,
            ),
        ] {
            let bad = json!({"error":error});
            for (account, limits) in [(&offline, &bad), (&bad, &offline)] {
                let row = decode(profile.clone(), account, limits);
                assert_eq!(row.issue, Some(issue));
                assert_eq!(
                    row.status,
                    if issue == SignInIssue::Deactivated {
                        State::Deactivated
                    } else {
                        State::Login
                    }
                );
                assert!(!row.status.retry() && !row.verified());
            }
        }
        for (err, expected) in [
            (json!({"code":-32603}), State::Error),
            (json!({"code":401}), State::Login),
            (json!({"message":"401 Unauthorized"}), State::Login),
            (json!({"message":"403 Forbidden"}), State::Error),
            (
                json!({"message":"account_deactivated_unknown"}),
                State::Error,
            ),
            (json!({"message":"auth timeout"}), State::Timeout),
            (
                json!({"message":"authentication failed: workspace routing discovery failed"}),
                State::Network,
            ),
        ] {
            let row = decode(profile.clone(), &json!({"error":err}), &Value::Null);
            assert_eq!(row.status, expected);
            assert_eq!(row.issue, None);
        }
        let revoked = json!({"error":{"message":"token_revoked"}});
        let deactivated = json!({"error":{"data":{"code":"account_deactivated"}}});
        assert_eq!(
            decode(profile.clone(), &revoked, &deactivated).status,
            State::Deactivated
        );
        let api = json!({"result":{"account":{"type":"apiKey"}}});
        assert_eq!(decode(profile, &api, &deactivated).status, State::Api);
    }

    #[test]
    fn only_an_automatic_handoff_keeps_reconnecting_after_the_fourth_retry() {
        assert_eq!(network_delays(false).collect::<Vec<_>>(), [2, 5, 10, 20]);
        assert_eq!(
            network_delays(true).take(7).collect::<Vec<_>>(),
            [2, 5, 10, 20, 30, 30, 30]
        );
    }

    #[test]
    fn connection_failures_can_affect_either_request() {
        let profile = sample("1", 0., 0.).profile;
        let signed_in = json!({"result":{"account":{"type":"chatgpt"}}});
        let network = json!({"error":{"message":"failed to fetch codex rate limits: error sending request for url"}});
        let route = json!({"error":{"message":"workspace routing discovery failed"}});
        let timeout = json!({"error":{"message":"request timed out"}});
        let login = json!({"error":{"message":"login required"}});
        for (account, limits, expected) in [
            (&signed_in, &network, State::Network),
            (&route, &network, State::Network),
            (&json!({"result":{}}), &network, State::Network),
            (&signed_in, &timeout, State::Timeout),
            (&signed_in, &login, State::Login),
        ] {
            let row = decode(profile.clone(), account, limits);
            assert_eq!(row.status, expected);
            assert_eq!(row.status.retry(), expected != State::Login);
            assert!(!row.verified());
        }
    }
    #[test]
    fn invalid_data_never_admits_a_client() {
        let profile = sample("1", 0., 0.).profile;
        for val in [
            json!({}),
            json!(null),
            json!({"usedPercent":true}),
            json!({"usedPercent":-1}),
            json!({"usedPercent":1,"resetsAt":-2}),
            json!({"usedPercent":"1"}),
        ] {
            let r = decode(
                profile.clone(),
                &json!({"result":{"account":{}}}),
                &json!({"result":{"rateLimits":{"primary":val}}}),
            );
            assert!(!r.verified());
        }
        let mut r = sample("1", 14., 22.);
        assert!(r.verified());
        let safe = serde_json::to_string(&r).unwrap();
        assert!(
            !safe.contains("never-cache") && !safe.contains("email") && !safe.contains("standard")
        );
        r.primary = None;
        assert!(r.verified());
        r.secondary = None;
        assert!(!r.verified());
    }
    #[test]
    fn reject_contradictory_or_malformed_replies() {
        let profile = sample("1", 0., 0.).profile;
        let mut account = json!({"result":{"account":{"type":"chatgpt"}}});
        let mut limits = json!({"result":{"rateLimits":{"primary":{"usedPercent":8}}}});
        assert!(decode(profile.clone(), &account, &limits).verified());
        limits["result"]["ordinaryUsageAllowed"] = json!("false");
        assert!(!decode(profile.clone(), &account, &limits).verified());
        limits["result"]["ordinaryUsageAllowed"] = Value::Null;
        assert_eq!(
            decode(profile.clone(), &account, &limits).status,
            State::Unknown
        );
        limits["result"]["rateLimits"]["primary"]["usedPercent"] = json!(100);
        assert_eq!(
            decode(profile.clone(), &account, &limits).status,
            State::HourLimit
        );
        limits["result"]["rateLimits"]["primary"]["usedPercent"] = json!(8);
        limits["result"]["ordinaryUsageAllowed"] = json!(true);
        for (field, value) in [
            ("spendControlReached", json!(true)),
            (
                "rateLimitReachedType",
                json!("workspace_member_usage_limit_reached"),
            ),
        ] {
            limits["result"]["rateLimits"][field] = value;
            assert_eq!(
                decode(profile.clone(), &account, &limits).status,
                State::Limit
            );
            limits["result"]["rateLimits"][field] = Value::Null;
        }
        assert!(decode(profile.clone(), &account, &limits).verified());
        account["error"] = json!({"message":"unavailable"});
        assert!(!decode(profile, &account, &limits).verified());
    }
    #[test]
    fn a_deferred_balance_uses_the_confirmed_reset_and_observes_the_weekly_limit() {
        let mut row = sample("2", 96., 35.);
        assert_eq!(row.reset(0., 10., true), None);
        row.primary.as_mut().unwrap().resets_at = Some(150.);
        assert_eq!(row.reset(0., 10., false), None);
        assert_eq!(row.reset(0., 10., true), Some(150.));
        assert_eq!(row.reset(0., 150., true), None);
        row.status = State::WeekLimit;
        row.secondary.as_mut().unwrap().used_percent = 100.;
        row.secondary.as_mut().unwrap().resets_at = Some(100.);
        assert_eq!(row.reset(0., 10., true), Some(150.));
        row.secondary.as_mut().unwrap().resets_at = Some(200.);
        assert_eq!(row.reset(0., 10., true), Some(200.));
    }
    #[test]
    fn both_windows_must_clear() {
        let mut r = sample("2", 100., 100.);
        r.primary.as_mut().unwrap().resets_at = Some(150.);
        assert_eq!(r.reset(0., 10., false), None);
        r.secondary.as_mut().unwrap().resets_at = Some(300.);
        assert_eq!(r.reset(0., 10., false), Some(300.));
        assert_eq!(r.reset(400., 10., false), Some(400.));
    }
}
