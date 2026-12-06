//! How much of each saved account's usage limits is used, asked from the
//! provider's own service with that account's saved credentials. Read only:
//! the credentials are read in memory and never refreshed or written here.

use crate::ctx::Ctx;
use crate::ops;
use crate::provider::{Provider, UsageApi};
use crate::store::{self, Meta};
use crate::util;
use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use anyhow::Result;
use serde::Serialize;
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Where the Codex CLI refreshes its ChatGPT login, and the public client id
/// of the open-source Codex CLI it refreshes it as.
pub const CODEX_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
const CODEX_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
/// The reason shown when a saved login can no longer be refreshed (the
/// service's error code may follow in parentheses).
pub const RELOGIN: &str = "the saved login can no longer be refreshed; sign in to this account again";
pub const CODEX_RELOGIN: &str = RELOGIN;
/// Where Claude Code refreshes its login, and the public client id of
/// Claude Code it refreshes it as.
pub const CLAUDE_TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
const CLAUDE_CODE_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
/// ChatGPT's endpoint the Codex CLI and app use for their usage display.
pub const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
/// Anthropic's endpoint Claude Code's `/usage` and the Claude apps use.
pub const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
/// OpenCode's site; the Go allowance is at `/zen/go/v1/usage` and Console
/// budgets at `<console>/api/policies/current-budgets`.
pub const OPENCODE_URL: &str = "https://opencode.ai";
/// The billing summary Grok's `/usage` shows.
pub const GROK_BILLING_URL: &str = "https://cli-chat-proxy.grok.com/v1/billing?format=credits";
const TIMEOUT_SECS: u64 = 15;

/// One rolling limit, such as "5 hours" or "a week".
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Window {
    /// Length of the window in minutes (300 = 5 hours, 10080 = a week).
    pub minutes: u64,
    pub used_percent: f64,
    /// When the window resets, as Unix seconds.
    pub resets_at: Option<u64>,
    /// What the window is limited to, when not everything (e.g. "Opus").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Usage {
    /// The subscription, e.g. "plus" or "pro".
    pub plan: Option<String>,
    pub windows: Vec<Window>,
    /// Whether the account is out of quota right now.
    pub limit_reached: bool,
    /// Rate-limit reset vouchers the account holds: each one resets a used
    /// up limit once (redeemed in the Codex app).
    pub reset_vouchers: Option<Vouchers>,
    /// When the figures were read, for figures an app cached earlier
    /// rather than ones just asked from the service (Unix seconds).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub as_of: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Vouchers {
    pub available: u64,
    /// How many can be used right now (only when a limit is used up).
    pub usable_now: u64,
    /// When each available voucher expires (Unix seconds), soonest first.
    /// Empty if the list of vouchers could not be read.
    pub expires: Vec<u64>,
    /// When an app cached these (Unix seconds), for vouchers read from its
    /// cache rather than asked from the service just now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub as_of: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AccountUsage {
    Ok { usage: Usage },
    /// The saved login has expired or was signed out. Switching to the
    /// account and using it once makes the CLI refresh it.
    Expired,
    /// The account has no credentials usage can be asked with (e.g. an API
    /// key login).
    Unavailable { reason: String },
    Failed { error: String },
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountReport {
    pub name: String,
    pub active: bool,
    #[serde(flatten)]
    pub usage: AccountUsage,
}

/// What a query needs, gathered up front so the network calls can run in
/// parallel without the context.
enum Query {
    Codex { token: String, account_id: Option<String> },
    /// `resets`: free limit resets found in the app's cache, if any.
    Claude { token: String, plan: Option<String>, resets: Option<Vouchers> },
    Grok { token: String },
    AntigravityLocal {
        daemon_dir: std::path::PathBuf,
        email: String,
        /// Antigravity's CLI, asked when the app is closed.
        cli: Option<std::path::PathBuf>,
    },
    OpenCode { token: String, org: String, console: String },
    Done(AccountUsage),
}

/// The decryption key of Claude Desktop's safeStorage, read from the
/// keychain at most once per lookup (macOS may ask the user to allow it).
type KeyCache = Option<std::result::Result<[u8; 16], String>>;

/// Usage of every saved account of `p`, in account order. `None` when the
/// provider has no known usage service.
pub fn accounts(ctx: &Ctx, p: &Provider) -> Result<Option<Vec<AccountReport>>> {
    let Some(api) = &p.usage else {
        return Ok(None);
    };
    let metas = store::list(ctx, &p.id)?;
    let active = store::active(ctx, &p.id)?;
    let mut key: KeyCache = None;
    let queries: Vec<Query> = metas
        .iter()
        .map(|meta| prepare(ctx, p, api, meta, active.as_deref(), &mut key))
        .collect();
    let urls = Endpoints::new(ctx);
    let mut results: Vec<AccountUsage> = std::thread::scope(|scope| {
        let handles: Vec<_> = queries
            .into_iter()
            .map(|query| {
                let urls = &urls;
                scope.spawn(move || urls.run(query))
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join().unwrap_or_else(|_| AccountUsage::Failed {
                    error: "internal error".into(),
                })
            })
            .collect()
    });
    // A saved login whose token has not run out can still be refused (the
    // service revoked it, or the clock disagrees). Refresh it once, as for
    // an expired one; only if that is refused too is a new sign-in needed.
    for (meta, result) in metas.iter().zip(results.iter_mut()) {
        if matches!(result, AccountUsage::Expired) && !ops::is_live_account(ctx, p, meta, active.as_deref()) {
            if let Some(query) = refresh_refused(ctx, p, api, meta, active.as_deref()) {
                *result = urls.run(query);
            }
        }
    }
    // Antigravity's CLI does not say whose figures it reports. If the login
    // was switched meanwhile, they are not this account's.
    if matches!(api, UsageApi::AntigravityLocal { .. }) {
        let live = p.live_identity(ctx);
        for (meta, result) in metas.iter().zip(results.iter_mut()) {
            if matches!(result, AccountUsage::Ok { .. }) && live != meta.identity {
                *result = AccountUsage::Unavailable { reason: ANTIGRAVITY_NOT_LIVE.into() };
            }
        }
    }
    Ok(Some(
        metas
            .into_iter()
            .zip(results)
            .map(|(meta, usage)| AccountReport {
                active: active.as_deref() == Some(meta.name.as_str()),
                name: meta.name,
                usage,
            })
            .collect(),
    ))
}

/// Where each service is asked; tests point them at a local server.
struct Endpoints {
    codex: String,
    claude: String,
    grok: String,
    opencode: Option<String>,
}

impl Endpoints {
    fn new(ctx: &Ctx) -> Self {
        Endpoints {
            codex: ctx.var("AIOM_CODEX_USAGE_URL").unwrap_or(CODEX_USAGE_URL).to_string(),
            claude: ctx.var("AIOM_CLAUDE_USAGE_URL").unwrap_or(CLAUDE_USAGE_URL).to_string(),
            grok: ctx.var("AIOM_GROK_BILLING_URL").unwrap_or(GROK_BILLING_URL).to_string(),
            opencode: ctx.var("AIOM_OPENCODE_URL").map(str::to_string),
        }
    }

    fn run(&self, query: Query) -> AccountUsage {
        match query {
            Query::Done(result) => result,
            Query::Codex { token, account_id } => codex(&self.codex, &token, account_id.as_deref()),
            Query::Claude { token, plan, resets } => {
                let mut result = claude(&self.claude, &token, plan);
                if let AccountUsage::Ok { usage } = &mut result {
                    usage.reset_vouchers = resets;
                }
                result
            }
            Query::Grok { token } => grok(&self.grok, &token),
            Query::AntigravityLocal { daemon_dir, email, cli } => match (antigravity_local(&daemon_dir, &email), cli) {
                (AccountUsage::Unavailable { reason }, Some(cli)) if reason == ANTIGRAVITY_CLOSED => {
                    antigravity_cli(&cli, CLI_TIMEOUT)
                }
                (result, _) => result,
            },
            Query::OpenCode { token, org, console } => opencode(self.opencode.as_deref(), &token, &org, &console),
        }
    }
}

/// For a saved login the service refused although its token had not run
/// out: refresh it now, for the services AIOM can refresh logins of.
fn refresh_refused(ctx: &Ctx, p: &Provider, api: &UsageApi, meta: &Meta, active: Option<&str>) -> Option<Query> {
    let load = |artifact: &str| ops::account_artifact(ctx, p, meta, active, artifact).ok().flatten();
    let now = util::now_secs();
    match api {
        UsageApi::Codex { artifact } => {
            let data = load(artifact)?;
            let url = ctx.var("AIOM_CODEX_TOKEN_URL").unwrap_or(CODEX_TOKEN_URL);
            Some(codex_refresh(ctx, p, meta, artifact, &data, url, now))
        }
        UsageApi::ClaudeCode { artifacts } => {
            let (artifact, data) = artifacts
                .iter()
                .filter(|id| p.artifacts.iter().any(|a| &a.id == *id))
                .find_map(|id| load(id).map(|data| (id, data)))?;
            let url = ctx.var("AIOM_CLAUDE_TOKEN_URL").unwrap_or(CLAUDE_TOKEN_URL);
            Some(claude_code_refresh(ctx, p, meta, artifact, &data, url, now))
        }
        _ => None,
    }
}

fn no_login() -> Query {
    Query::Done(AccountUsage::Unavailable {
        reason: "no saved login".into(),
    })
}

fn failed(error: impl Into<String>) -> Query {
    Query::Done(AccountUsage::Failed { error: error.into() })
}

fn prepare(
    ctx: &Ctx,
    p: &Provider,
    api: &UsageApi,
    meta: &Meta,
    active: Option<&str>,
    key: &mut KeyCache,
) -> Query {
    let load = |artifact: &str| ops::account_artifact(ctx, p, meta, active, artifact);
    let now = util::now_secs();
    match api {
        UsageApi::Codex { artifact } => match load(artifact) {
            Ok(Some(data)) => match codex_query(&data, now) {
                // A saved login that is not in use: refresh it the way the
                // Codex CLI would, and keep the new tokens in the snapshot.
                // The live login is left to Codex, which refreshes it itself.
                Query::Done(AccountUsage::Expired) if !ops::is_live_account(ctx, p, meta, active) => {
                    let url = ctx.var("AIOM_CODEX_TOKEN_URL").unwrap_or(CODEX_TOKEN_URL);
                    codex_refresh(ctx, p, meta, artifact, &data, url, now)
                }
                query => query,
            },
            Ok(None) => no_login(),
            Err(err) => failed(format!("{err:#}")),
        },
        UsageApi::ClaudeCode { artifacts } => {
            // The keychain copy exists only where the keychain is used.
            let present = artifacts.iter().filter(|id| p.artifacts.iter().any(|a| &a.id == *id));
            for artifact in present {
                match load(artifact) {
                    Ok(Some(data)) => {
                        return match claude_code_query(&data, now) {
                            // A saved login that is not in use: refresh it as
                            // Claude Code would and keep the new tokens.
                            Query::Done(AccountUsage::Expired) if !ops::is_live_account(ctx, p, meta, active) => {
                                let url = ctx.var("AIOM_CLAUDE_TOKEN_URL").unwrap_or(CLAUDE_TOKEN_URL);
                                claude_code_refresh(ctx, p, meta, artifact, &data, url, now)
                            }
                            query => query,
                        }
                    }
                    Ok(None) => {}
                    Err(err) => return failed(format!("{err:#}")),
                }
            }
            no_login()
        }
        UsageApi::ClaudeDesktop {
            artifact,
            keychain_service,
            keychain_account,
            cache_dir,
        } => {
            let data = match load(artifact) {
                Ok(Some(data)) => data,
                Ok(None) => return no_login(),
                Err(err) => return failed(format!("{err:#}")),
            };
            let key = key.get_or_insert_with(|| safe_storage_key(ctx, keychain_service, keychain_account));
            match key {
                Ok(key) => claude_desktop_query(&data, key, now, Some(cache_dir)),
                Err(err) => failed(err.clone()),
            }
        }
        UsageApi::AntigravityLocal { daemon_dir } => {
            let live = p.live_identity(ctx);
            let signed_in = active == Some(meta.name.as_str()) && live.is_some() && live == meta.identity;
            if !signed_in {
                return Query::Done(AccountUsage::Unavailable {
                    reason: ANTIGRAVITY_NOT_LIVE.into(),
                });
            }
            Query::AntigravityLocal {
                daemon_dir: daemon_dir.clone(),
                email: meta.identity.clone().unwrap_or_default(),
                cli: p.shared_cli_path(ctx),
            }
        }
        UsageApi::GrokBotCache { dir } => match &meta.identity {
            Some(id) => Query::Done(grok_bot_cached(dir, id, now)),
            None => no_login(),
        },
        UsageApi::OpenCode { artifact } => match load(artifact) {
            Ok(Some(data)) => opencode_query(&data, now),
            Ok(None) => no_login(),
            Err(err) => failed(format!("{err:#}")),
        },
        UsageApi::Grok { artifact } => match load(artifact) {
            Ok(Some(data)) => grok_query(&data, now),
            Ok(None) => no_login(),
            Err(err) => failed(format!("{err:#}")),
        },
        UsageApi::GrokBuildPlan { artifact } => match load(artifact) {
            Ok(Some(data)) => Query::Done(grok_build_plan(&data)),
            Ok(None) => no_login(),
            Err(err) => failed(format!("{err:#}")),
        },
    }
}

/// The plan in Grok Build's saved `cursorAuth/` rows (`{"ItemTable": [{"key":
/// …, "value": …}, …]}`): the membership type, with the subscription's
/// state when it is not active. No figures: Grok Build does not keep them.
pub fn grok_build_plan(rows: &[u8]) -> AccountUsage {
    let json: Value = serde_json::from_slice(rows).unwrap_or(Value::Null);
    let get = |key: &str| {
        json["ItemTable"].as_array()?.iter().find_map(|row| {
            (row["key"] == key).then(|| row["value"].as_str().map(str::trim).filter(|v| !v.is_empty()))?
        })
    };
    let Some(plan) = get("cursorAuth/stripeMembershipType") else {
        return AccountUsage::Unavailable {
            reason: "Grok Build has not recorded this account's plan; open Grok Build with it once".into(),
        };
    };
    let plan = match get("cursorAuth/stripeSubscriptionStatus") {
        Some(status) if !status.eq_ignore_ascii_case("active") => format!("{plan} ({status})"),
        _ => plan.to_string(),
    };
    AccountUsage::Ok {
        usage: Usage {
            plan: Some(plan),
            windows: Vec::new(),
            limit_reached: false,
            reset_vouchers: None,
            as_of: None,
        },
    }
}

/// Grok Bot's own cache of an account's weekly usage, kept per account
/// while other accounts are active. Offline: nothing is asked of a service.
fn grok_bot_cached(dir: &std::path::Path, account: &str, now: u64) -> AccountUsage {
    let id: String = account
        .bytes()
        .map(|b| match b {
            b'|' => "%7C".to_string(),
            _ => (b as char).to_string(),
        })
        .collect();
    let path = crate::provider::grok_bot_slice(dir, &format!("sand.client.slice.account.{id}.weekly-usage.cache"));
    let Some(json) = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else {
        return AccountUsage::Unavailable {
            reason: "Grok Bot has not cached this account's usage yet; open Grok Bot with it once".into(),
        };
    };
    parse_grok_bot(&json, now)
}

pub fn parse_grok_bot(json: &Value, _now: u64) -> AccountUsage {
    let value = &json["value"];
    if value["kind"] != "present" {
        return AccountUsage::Unavailable {
            reason: "Grok Bot has no usage reading for this account".into(),
        };
    }
    let usage = &value["reading"]["usage"];
    let Some(percent) = usage["percentUsed"].as_f64() else {
        return AccountUsage::Unavailable {
            reason: "Grok Bot's usage cache has no percentage".into(),
        };
    };
    let percent = percent.clamp(0.0, 100.0);
    let refuses = usage["wouldRefuseSend"].as_bool().unwrap_or(false);
    AccountUsage::Ok {
        usage: Usage {
            plan: usage["unifiedPlanName"]
                .as_str()
                .or_else(|| usage["grokPlanLabel"].as_str())
                .map(str::to_string),
            windows: vec![Window {
                minutes: 10_080,
                used_percent: percent,
                resets_at: usage["nextResetMs"].as_u64().map(|ms| ms / 1000),
                scope: None,
            }],
            limit_reached: refuses || percent >= 100.0,
            reset_vouchers: None,
            as_of: value["reading"]["readAtMs"].as_u64().map(|ms| ms / 1000),
        },
    }
}

/// The OpenCode Console login among saved OpenCode 2.x database rows:
/// `{"credential": [{"integration_id": "opencode", "value": "<JSON>", …}]}`
/// where the value holds `access`, `expires` (ms) and `metadata.server`
/// and `metadata.orgID`. Only an unexpired token is used.
fn opencode_query(rows: &[u8], now: u64) -> Query {
    let Ok(json) = serde_json::from_slice::<Value>(rows) else {
        return Query::Done(AccountUsage::Unavailable {
            reason: "this login predates OpenCode 2; its usage cannot be read".into(),
        });
    };
    let mut logins: Vec<&Value> = json["credential"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["integration_id"] == "opencode")
        .collect();
    logins.sort_by_key(|row| std::cmp::Reverse(row["active"].as_i64().unwrap_or(0)));
    let Some(value) = logins
        .iter()
        .find_map(|row| row["value"].as_str().and_then(|v| serde_json::from_str::<Value>(v).ok()))
    else {
        return Query::Done(AccountUsage::Unavailable {
            reason: "not signed in to OpenCode Console; usage is only known for OpenCode Go and Console".into(),
        });
    };
    let (Some(token), Some(org)) = (
        value["access"].as_str().filter(|t| !t.is_empty()),
        value.pointer("/metadata/orgID").and_then(Value::as_str),
    ) else {
        return no_login();
    };
    if value["expires"].as_u64().is_some_and(|ms| ms <= now * 1000) {
        return Query::Done(AccountUsage::Expired);
    }
    let console = value
        .pointer("/metadata/server")
        .and_then(Value::as_str)
        .unwrap_or("https://opencode.ai/console")
        .trim_end_matches('/')
        .to_string();
    Query::OpenCode {
        token: token.to_string(),
        org: org.to_string(),
        console,
    }
}

/// OpenCode Go's allowance and the workspace's Console budgets. Either may
/// be missing (403): no Go subscription, or no budgets allowed to be seen.
fn opencode(test_url: Option<&str>, token: &str, org: &str, console: &str) -> AccountUsage {
    let auth = format!("Bearer {token}");
    let base = [("Authorization", auth.as_str()), ("Accept", "application/json"), ("User-Agent", "aiom")];
    let origin = match test_url {
        Some(url) => url.trim_end_matches('/').to_string(),
        None => console
            .find("://")
            .and_then(|i| console[i + 3..].find('/').map(|j| console[..i + 3 + j].to_string()))
            .unwrap_or_else(|| OPENCODE_URL.to_string()),
    };
    let console = match test_url {
        Some(url) => format!("{}/console", url.trim_end_matches('/')),
        None => console.to_string(),
    };
    let mut go_headers = base.to_vec();
    go_headers.push(("x-opencode-org-id", org));
    let go = match util::http_get(&format!("{origin}/zen/go/v1/usage"), &go_headers, TIMEOUT_SECS) {
        Ok((200, body)) => serde_json::from_slice::<Value>(&body).ok(),
        Ok((401, _)) => return AccountUsage::Expired,
        Ok((403, _)) => None,
        Ok((code, body)) => return AccountUsage::Failed { error: service_error(code, &body) },
        Err(err) => return AccountUsage::Failed { error: format!("{err:#}") },
    };
    let budgets = match util::http_get(&format!("{console}/api/policies/current-budgets"), &base, TIMEOUT_SECS) {
        Ok((200, body)) => serde_json::from_slice::<Value>(&body).ok(),
        Ok((401, _)) => return AccountUsage::Expired,
        Ok((403, _)) => None,
        Ok((code, body)) => return AccountUsage::Failed { error: service_error(code, &body) },
        Err(err) => return AccountUsage::Failed { error: format!("{err:#}") },
    };
    parse_opencode(go.as_ref(), budgets.as_ref())
}

/// Go's rolling, weekly and monthly windows, then one window per budget.
pub fn parse_opencode(go: Option<&Value>, budgets: Option<&Value>) -> AccountUsage {
    let mut windows = Vec::new();
    let mut limit_reached = false;
    if let Some(usage) = go.map(|g| &g["usage"]) {
        for (key, minutes, scope) in [("rolling", 0, Some("Go rolling")), ("weekly", 10_080, Some("Go")), ("monthly", 0, Some("Go monthly"))] {
            let w = &usage[key];
            let Some(percent) = w["percent"].as_f64() else { continue };
            limit_reached |= w["status"] == "rate-limited";
            windows.push(Window {
                minutes,
                used_percent: percent.clamp(0.0, 100.0),
                resets_at: w["resetsAt"].as_str().and_then(util::parse_utc).or_else(|| w["resetsAt"].as_u64().map(|ms| ms / 1000)),
                scope: scope.map(str::to_string),
            });
        }
    }
    for budget in budgets.and_then(Value::as_array).into_iter().flatten() {
        let (Some(limit), Some(spent)) = (budget["limitDollars"].as_f64(), budget["spentDollars"].as_f64()) else {
            continue;
        };
        if limit <= 0.0 {
            continue;
        }
        let used = (spent / limit * 100.0).clamp(0.0, 100.0);
        limit_reached |= spent >= limit;
        let per = budget["per"].as_str().unwrap_or("period");
        windows.push(Window {
            minutes: 0,
            used_percent: used,
            resets_at: budget["resetsAt"].as_str().and_then(util::parse_utc),
            scope: Some(format!("budget ${spent:.2}/${limit:.2} per {per}")),
        });
    }
    if windows.is_empty() {
        return AccountUsage::Unavailable {
            reason: "no OpenCode Go subscription and no Console budgets on this workspace".into(),
        };
    }
    AccountUsage::Ok {
        usage: Usage {
            plan: go.map(|_| "OpenCode Go".to_string()),
            windows,
            limit_reached,
            reset_vouchers: None,
            as_of: None,
        },
    }
}

/// Grok's `auth.json`: `{"<issuer>::<client>": {"key": …, "expires_at": …}}`.
fn grok_query(auth: &[u8], now: u64) -> Query {
    let Ok(Value::Object(root)) = serde_json::from_slice::<Value>(auth) else {
        return failed("the saved Grok login is not valid JSON");
    };
    let Some(entry) = root.values().find(|v| v["key"].as_str().is_some_and(|k| !k.is_empty())) else {
        return no_login();
    };
    if entry["expires_at"].as_str().and_then(util::parse_utc).is_some_and(|exp| exp <= now) {
        return Query::Done(AccountUsage::Expired);
    }
    Query::Grok { token: entry["key"].as_str().unwrap_or_default().to_string() }
}

fn grok(url: &str, token: &str) -> AccountUsage {
    let auth = format!("Bearer {token}");
    let headers = [
        ("Authorization", auth.as_str()),
        ("x-grok-client-mode", "cli"),
        ("Accept", "application/json"),
        ("User-Agent", "aiom"),
    ];
    match util::http_get(url, &headers, TIMEOUT_SECS) {
        Ok((200, body)) => match serde_json::from_slice::<Value>(&body) {
            Ok(json) => AccountUsage::Ok { usage: parse_grok(&json) },
            Err(_) => AccountUsage::Failed { error: "the usage service answered with something other than JSON".into() },
        },
        Ok((401, _)) => AccountUsage::Expired,
        Ok((code, body)) => AccountUsage::Failed { error: service_error(code, &body) },
        Err(err) => AccountUsage::Failed { error: format!("{err:#}") },
    }
}

/// Grok reports its billing period and pay-as-you-go spending, not how much
/// of the subscription's own allowance is used. The period becomes a window
/// with no percentage unless an on-demand cap is set, in which case it shows
/// how much of that cap is spent.
pub fn parse_grok(json: &Value) -> Usage {
    let config = &json["config"];
    let period = &config["currentPeriod"];
    let start = period["start"].as_str().and_then(util::parse_utc);
    let end = period["end"].as_str().and_then(util::parse_utc);
    let minutes = match (start, end) {
        (Some(s), Some(e)) if e > s => (e - s) / 60,
        _ => 10_080,
    };
    let cap = config["onDemandCap"]["val"].as_f64().unwrap_or(0.0);
    let used = config["onDemandUsed"]["val"].as_f64().unwrap_or(0.0);
    let mut windows = Vec::new();
    if cap > 0.0 {
        windows.push(Window {
            minutes,
            used_percent: (used / cap * 100.0).clamp(0.0, 100.0),
            resets_at: end,
            scope: Some("on-demand".into()),
        });
    }
    Usage {
        plan: None,
        limit_reached: cap > 0.0 && used >= cap,
        windows,
        reset_vouchers: None,
        as_of: None,
    }
}

pub const ANTIGRAVITY_NOT_LIVE: &str =
    "only the account signed in to Antigravity right now can be checked; switch to it to see its usage";
pub const ANTIGRAVITY_CLOSED: &str = "open Antigravity or install its CLI (agy) to see this account's usage";
pub const ANTIGRAVITY_OTHER: &str = "Antigravity is signed in to another account right now";

/// The registration the running Antigravity writes for local clients:
/// `hub_<port>.json` with its ports and a local CSRF token. The newest one.
fn antigravity_hub(dir: &std::path::Path) -> Option<(u64, String)> {
    let mut hubs: Vec<_> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with("hub_") && name.ends_with(".json")
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    hubs.sort();
    let (_, path) = hubs.pop()?;
    let json: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    Some((json["httpPort"].as_u64()?, json["csrfToken"].as_str()?.to_string()))
}

/// Ask the Antigravity running on this Mac what its signed-in user's plan
/// and model quotas are. Local only: nothing leaves the machine.
fn antigravity_local(dir: &std::path::Path, email: &str) -> AccountUsage {
    let closed = || AccountUsage::Unavailable { reason: ANTIGRAVITY_CLOSED.into() };
    let Some((port, csrf)) = antigravity_hub(dir) else {
        return closed();
    };
    let headers = [
        ("X-Codeium-Csrf-Token", csrf.as_str()),
        ("Content-Type", "application/json"),
        ("Connect-Protocol-Version", "1"),
    ];
    let service = format!("http://127.0.0.1:{port}/exa.language_server_pb.LanguageServerService");
    let mut result = match util::http_post(&format!("{service}/GetUserStatus"), &headers, "{}", TIMEOUT_SECS) {
        Ok((200, body)) => match serde_json::from_slice::<Value>(&body) {
            Ok(json) => parse_antigravity_status(&json, email),
            Err(_) => AccountUsage::Failed { error: "Antigravity answered with something other than JSON".into() },
        },
        Ok((code, body)) => AccountUsage::Failed { error: service_error(code, &body) },
        // Nothing listening: the registration is left over from an
        // Antigravity that has quit.
        Err(_) => closed(),
    };
    // The summary Antigravity's own "View Usage" shows: the 5-hour and
    // weekly limits of each model group. Preferred over the per-model 5-hour
    // figures above when it is there.
    if let AccountUsage::Ok { usage } = &mut result {
        if let Ok((200, body)) = util::http_post(&format!("{service}/RetrieveUserQuotaSummary"), &headers, "{}", TIMEOUT_SECS) {
            if let Ok(json) = serde_json::from_slice::<Value>(&body) {
                let windows = parse_antigravity_summary(&json);
                if !windows.is_empty() {
                    usage.limit_reached = windows.iter().any(|w| w.used_percent >= 100.0);
                    usage.windows = windows;
                }
            }
        }
    }
    result
}

/// How long `agy usage` may take.
const CLI_TIMEOUT: Duration = Duration::from_secs(30);
/// Held while aiom runs Antigravity's CLI, and while the login is swapped.
static CLI_LOCK: Mutex<()> = Mutex::new(());
/// Process id of the CLI aiom is running right now; 0 when none.
static CLI_PID: AtomicU32 = AtomicU32::new(0);

/// Wait until aiom is not running the CLI, and keep it from being run.
pub fn lock_cli() -> MutexGuard<'static, ()> {
    CLI_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether `pid` is the CLI aiom itself is running for a usage lookup.
pub fn is_own_cli(pid: u32) -> bool {
    CLI_PID.load(Ordering::SeqCst) == pid
}

/// Ask Antigravity's CLI (`agy usage`) for the limits of the signed-in
/// account. The CLI asks Google itself, with its own login.
fn antigravity_cli(program: &std::path::Path, timeout: Duration) -> AccountUsage {
    let failed = |error: String| AccountUsage::Failed { error };
    let _lock = lock_cli();
    let child = Command::new(program)
        .args(["usage", "--output-format", "json"])
        // Not the caller's folder: the CLI treats it as a workspace.
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(err) => return failed(format!("running {}: {err}", program.display())),
    };
    CLI_PID.store(child.id(), Ordering::SeqCst);
    // The answer is one line. Read just that, in a thread: waiting for the
    // end of the output could take forever if the CLI leaves a helper behind.
    let (send, receive) = std::sync::mpsc::channel();
    if let Some(out) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut line = String::new();
            let _ = BufReader::new(out).read_line(&mut line);
            let _ = send.send(line);
        });
    }
    let deadline = Instant::now() + timeout;
    let line = receive.recv_timeout(timeout);
    // It may still be saving a refreshed login: let it exit by itself.
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    CLI_PID.store(0, Ordering::SeqCst);
    let Ok(line) = line else {
        return failed(format!("Antigravity's CLI did not answer within {} seconds", timeout.as_secs()));
    };
    match serde_json::from_str::<Value>(&line) {
        Ok(json) => parse_antigravity_cli(&json),
        Err(_) => failed("Antigravity's CLI did not report usage; run `agy usage` in a terminal to see why".into()),
    }
}

/// `agy usage --output-format json`: `{"status": "SUCCESS", "command":
/// {"data": {"groups": [{"name", "buckets": [{"window", "remaining_fraction",
/// "reset_time"}]}]}}}`, the same groups as the app's summary.
pub fn parse_antigravity_cli(json: &Value) -> AccountUsage {
    let groups = json.pointer("/command/data/groups").and_then(Value::as_array);
    let windows = quota_groups(groups, "name", "remaining_fraction", "reset_time");
    if windows.is_empty() {
        let status = json["status"].as_str().unwrap_or("no status");
        return AccountUsage::Failed {
            error: format!("Antigravity's CLI reported no limits ({status}); run `agy usage` in a terminal to see why"),
        };
    }
    AccountUsage::Ok {
        usage: Usage {
            plan: None,
            limit_reached: windows.iter().any(|w| w.used_percent >= 100.0),
            windows,
            reset_vouchers: None,
            as_of: None,
        },
    }
}

/// `{"response": {"groups": [{"displayName", "buckets": [{"window": "5h" |
/// "weekly", "remainingFraction", "resetTime"?}]}]}}`.
pub fn parse_antigravity_summary(json: &Value) -> Vec<Window> {
    let groups = json.pointer("/response/groups").and_then(Value::as_array);
    quota_groups(groups, "displayName", "remainingFraction", "resetTime")
}

/// The limits of each model group, given what the fields are called: per
/// group, the 5-hour window first, then the weekly one.
fn quota_groups(groups: Option<&Vec<Value>>, name: &str, remaining: &str, reset: &str) -> Vec<Window> {
    let mut windows = Vec::new();
    for group in groups.into_iter().flatten() {
        let name = group[name].as_str().unwrap_or("models").to_string();
        let mut buckets: Vec<Window> = group["buckets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|b| {
                let fraction = b[remaining].as_f64()?;
                let minutes = match b["window"].as_str() {
                    Some("5h") => 300,
                    Some("weekly") => 10_080,
                    Some("daily") => 1_440,
                    _ => 0,
                };
                // An untouched limit has no reset time; the CLI writes 1970.
                Some(Window {
                    minutes,
                    used_percent: ((1.0 - fraction) * 100.0).clamp(0.0, 100.0),
                    resets_at: b[reset].as_str().and_then(util::parse_utc).filter(|t| *t > 0),
                    scope: Some(name.clone()),
                })
            })
            .collect();
        buckets.sort_by_key(|w| if w.minutes == 0 { u64::MAX } else { w.minutes });
        windows.extend(buckets);
    }
    windows
}

/// Antigravity's user status: plan, and every model's quota. Models share
/// quota pools, so models with the same remaining fraction and reset time
/// become one window, named after their families ("Gemini", "Claude").
pub fn parse_antigravity_status(json: &Value, email: &str) -> AccountUsage {
    let status = &json["userStatus"];
    let shown = status["email"].as_str().unwrap_or_default();
    if !shown.eq_ignore_ascii_case(email) {
        return AccountUsage::Unavailable { reason: ANTIGRAVITY_OTHER.into() };
    }
    // (remaining fraction, reset time) -> families, in first-seen order.
    let mut pools: Vec<((u64, String), Vec<String>)> = Vec::new();
    for model in status.pointer("/cascadeModelConfigData/clientModelConfigs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(fraction) = model.pointer("/quotaInfo/remainingFraction").and_then(Value::as_f64) else {
            continue;
        };
        let reset = model.pointer("/quotaInfo/resetTime").and_then(Value::as_str).unwrap_or("").to_string();
        let family = model["label"]
            .as_str()
            .and_then(|l| l.split_whitespace().next())
            .unwrap_or("model")
            .to_string();
        let key = ((fraction * 1e7).round() as u64, reset);
        match pools.iter_mut().find(|(k, _)| *k == key) {
            Some((_, families)) => {
                if !families.contains(&family) {
                    families.push(family);
                }
            }
            None => pools.push((key, vec![family])),
        }
    }
    let windows: Vec<Window> = pools
        .into_iter()
        .map(|((fraction, reset), families)| Window {
            minutes: 0,
            used_percent: ((1.0 - fraction as f64 / 1e7) * 100.0).clamp(0.0, 100.0),
            resets_at: util::parse_utc(&reset),
            scope: Some(families.join(" · ")),
        })
        .collect();
    AccountUsage::Ok {
        usage: Usage {
            plan: status.pointer("/planStatus/planInfo/planName").and_then(Value::as_str).map(str::to_string),
            limit_reached: windows.iter().any(|w| w.used_percent >= 100.0),
            windows,
            reset_vouchers: None,
            as_of: None,
        },
    }
}

/// "HTTP 403: <the service's own message>", the message shortened.
fn service_error(code: u16, body: &[u8]) -> String {
    let message = serde_json::from_slice::<Value>(body).ok().and_then(|j| {
        j.pointer("/error/message")
            .or_else(|| j.get("message"))
            .or_else(|| j.get("error"))
            .and_then(Value::as_str)
            .map(str::to_string)
    });
    match message {
        Some(m) => {
            let m: String = m.chars().take(160).collect();
            format!("the usage service answered HTTP {code}: {m}")
        }
        None => format!("the usage service answered HTTP {code}"),
    }
}

/// Electron's safeStorage key on macOS: PBKDF2-HMAC-SHA1 of the password
/// kept in the keychain, salt "saltysalt", 1003 rounds, 16 bytes.
fn safe_storage_key(ctx: &Ctx, service: &str, account: &str) -> std::result::Result<[u8; 16], String> {
    let password = match ctx.secrets.get(service, account) {
        Ok(Some(password)) => password,
        Ok(None) => return Err(format!("could not read \"{service}\" from the keychain (not found, or access was not allowed)")),
        Err(err) => return Err(format!("could not read \"{service}\" from the keychain: {err:#}")),
    };
    Ok(safe_storage_key_from(password.as_bytes()))
}

pub fn safe_storage_key_from(password: &[u8]) -> [u8; 16] {
    let mut key = [0u8; 16];
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, b"saltysalt", 1003, &mut key);
    key
}

/// Decrypt a safeStorage value (`v10` + AES-128-CBC, IV of 16 spaces).
pub fn safe_storage_decrypt(blob: &[u8], key: &[u8; 16]) -> Option<Vec<u8>> {
    let data = blob.strip_prefix(b"v10")?;
    cbc::Decryptor::<aes::Aes128>::new(key.into(), &[b' '; 16].into())
        .decrypt_padded_vec_mut::<Pkcs7>(data)
        .ok()
}

/// Pick a token from Claude Desktop's token cache: one that may read the
/// profile (the usage endpoint needs it) and has not expired, the
/// longest-lived first.
fn claude_desktop_query(snapshot: &[u8], key: &[u8; 16], now: u64, cache_dir: Option<&std::path::Path>) -> Query {
    let Ok(Value::Object(stored)) = serde_json::from_slice::<Value>(snapshot) else {
        return failed("the saved Claude login is not valid JSON");
    };
    let mut candidates = Vec::new();
    for name in ["oauth:tokenCacheV2", "oauth:tokenCache"] {
        let Some(blob) = stored.get(name).and_then(Value::as_str).and_then(util::b64url_decode) else {
            continue;
        };
        let Some(plain) = safe_storage_decrypt(&blob, key) else {
            return failed("could not decrypt the saved Claude login (was it saved on another Mac?)");
        };
        let Ok(Value::Object(cache)) = serde_json::from_slice::<Value>(&plain) else {
            continue;
        };
        for (scopes, entry) in cache {
            let Some(token) = entry["token"].as_str().filter(|t| !t.is_empty()) else {
                continue;
            };
            candidates.push((
                scopes.contains("user:profile"),
                entry["expiresAt"].as_u64().unwrap_or(u64::MAX),
                token.to_string(),
                entry["subscriptionType"].as_str().map(str::to_string),
                desktop_org(&scopes),
            ));
        }
    }
    if candidates.is_empty() {
        return no_login();
    }
    candidates.retain(|c| c.1 > now * 1000);
    candidates.sort_by_key(|c| std::cmp::Reverse((c.0, c.1)));
    match candidates.into_iter().next() {
        Some((_, _, token, plan, org)) => {
            let resets = cache_dir.zip(org).and_then(|(dir, org)| claude_desktop_resets(dir, &org, now));
            Query::Claude { token, plan, resets }
        }
        None => Query::Done(AccountUsage::Expired),
    }
}

/// The organization of a Claude Desktop token cache entry, whose key reads
/// `acct:<account>|<client>:<organization>:<API>:<scopes>`.
fn desktop_org(key: &str) -> Option<String> {
    let org = key.split_once('|')?.1.split(':').nth(1)?.trim();
    (!org.is_empty() && org.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')).then(|| org.to_string())
}

/// The free limit resets of `org` that Claude Desktop last showed: its usage
/// page asks claude.ai for them (`cedar_ember`), and the HTTP cache keeps
/// the answer. The OAuth usage endpoint does not give them out, so the
/// cache is the only offline place to read them; the figures are as of the
/// last time that page was open.
fn claude_desktop_resets(cache_dir: &std::path::Path, org: &str, now: u64) -> Option<Vouchers> {
    let path = format!("/api/organizations/{org}/usage?");
    let cached = crate::chromium::newest_cached_response(cache_dir, |url| {
        url.contains(&path) && url.contains("cedar_ember=1")
    })?;
    let json: Value = serde_json::from_slice(&cached.body).ok()?;
    parse_claude_resets(&json, cached.written_at, now)
}

/// Free limit resets in a claude.ai usage answer (`cedar_ember.grants`):
/// each grant holds `resets_left` resets usable until `ends_at`. Grants
/// that ran out or ended are left out. `None` when the account has none
/// to offer (not eligible, or no grants listed).
pub fn parse_claude_resets(json: &Value, cached_at: u64, now: u64) -> Option<Vouchers> {
    let ember = json.get("cedar_ember").filter(|e| e.is_object())?;
    if ember["eligible"] == false {
        return None;
    }
    let grants = ember["grants"].as_array()?;
    let mut expires = Vec::new();
    let mut usable_now = 0;
    for grant in grants {
        let left = grant["resets_left"].as_u64().unwrap_or(0);
        let Some(ends) = grant["ends_at"].as_str().and_then(util::parse_utc) else { continue };
        if left == 0 || ends <= now {
            continue;
        }
        if grant["usable_now"] == true && grant["paused"] != true {
            usable_now += left;
        }
        expires.extend(std::iter::repeat_n(ends, left as usize));
    }
    expires.sort_unstable();
    Some(Vouchers {
        available: expires.len() as u64,
        usable_now,
        expires,
        as_of: Some(cached_at),
    })
}

/// Claude Code's credentials: `{"claudeAiOauth": {"accessToken", "expiresAt" (ms), "subscriptionType"}}`.
/// Refresh a saved Claude Code login (`claudeAiOauth`), save the new tokens
/// in the account's snapshot right away, and ask for usage with them.
fn claude_code_refresh(
    ctx: &Ctx,
    p: &Provider,
    meta: &Meta,
    artifact: &str,
    credentials: &[u8],
    url: &str,
    now: u64,
) -> Query {
    let Ok(mut json) = serde_json::from_slice::<Value>(credentials) else {
        return failed("the saved Claude Code login is not valid JSON");
    };
    let oauth = &json["claudeAiOauth"];
    let Some(refresh) = oauth["refreshToken"].as_str().filter(|t| !t.is_empty()) else {
        return Query::Done(AccountUsage::Expired);
    };
    let scopes: Vec<&str> = oauth["scopes"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let mut body = serde_json::json!({
        "grant_type": "refresh_token",
        "refresh_token": refresh,
        "client_id": CLAUDE_CODE_CLIENT_ID,
    });
    if !scopes.is_empty() {
        body["scope"] = Value::from(scopes.join(" "));
    }
    let headers = [("Content-Type", "application/json"), ("Accept", "application/json")];
    let fresh = match util::http_post(url, &headers, &body.to_string(), TIMEOUT_SECS) {
        Ok((200, resp)) => match serde_json::from_slice::<Value>(&resp) {
            Ok(json) => json,
            Err(_) => return failed("the login service answered with something other than JSON"),
        },
        Ok((400 | 401, resp)) => return relogin(&resp),
        Ok((code, resp)) => return failed(service_error(code, &resp)),
        Err(err) => return failed(format!("{err:#}")),
    };
    let Some(access) = fresh["access_token"].as_str() else {
        return failed("the login service did not return an access token");
    };
    let oauth = &mut json["claudeAiOauth"];
    oauth["accessToken"] = Value::from(access);
    if let Some(refresh) = fresh["refresh_token"].as_str() {
        oauth["refreshToken"] = Value::from(refresh);
    }
    if let Some(secs) = fresh["expires_in"].as_u64() {
        oauth["expiresAt"] = Value::from((now + secs) * 1000);
    }
    if let Some(scope) = fresh["scope"].as_str() {
        oauth["scopes"] = Value::from(scope.split_whitespace().collect::<Vec<_>>());
    }
    let Ok(bytes) = serde_json::to_vec(&json) else {
        return failed("could not write the refreshed login");
    };
    if let Err(err) = ops::save_account_artifact(ctx, p, &meta.name, artifact, &bytes) {
        return failed(format!("the login was refreshed but could not be saved: {err:#}"));
    }
    claude_code_query(&bytes, now)
}

/// A refused refresh (invalid_grant, a reused or revoked token): only a new
/// sign-in helps. Keeps the service's error code for the message.
fn relogin(resp: &[u8]) -> Query {
    let why = serde_json::from_slice::<Value>(resp).ok().and_then(|j| {
        j.pointer("/error/code")
            .or_else(|| j.pointer("/error/type"))
            .or_else(|| j.pointer("/error"))
            .and_then(Value::as_str)
            .map(str::to_string)
    });
    Query::Done(AccountUsage::Unavailable {
        reason: match why {
            Some(why) => format!("{RELOGIN} ({why})"),
            None => RELOGIN.into(),
        },
    })
}

fn claude_code_query(credentials: &[u8], now: u64) -> Query {
    let Ok(json) = serde_json::from_slice::<Value>(credentials) else {
        return failed("the saved Claude Code login is not valid JSON");
    };
    let oauth = &json["claudeAiOauth"];
    let Some(token) = oauth["accessToken"].as_str().filter(|t| !t.is_empty()) else {
        return Query::Done(AccountUsage::Unavailable {
            reason: "not a Claude subscription login (API key logins have no usage limits to show)".into(),
        });
    };
    if oauth["expiresAt"].as_u64().is_some_and(|ms| ms <= now * 1000) {
        return Query::Done(AccountUsage::Expired);
    }
    Query::Claude {
        token: token.to_string(),
        plan: oauth["subscriptionType"].as_str().map(str::to_string),
        resets: None,
    }
}

fn claude(url: &str, token: &str, plan: Option<String>) -> AccountUsage {
    let auth = format!("Bearer {token}");
    let headers = [
        ("Authorization", auth.as_str()),
        ("anthropic-beta", "oauth-2025-04-20"),
        ("Accept", "application/json"),
        ("User-Agent", "aiom"),
    ];
    match util::http_get(url, &headers, TIMEOUT_SECS) {
        Ok((200, body)) => match serde_json::from_slice::<Value>(&body) {
            Ok(json) => AccountUsage::Ok {
                usage: parse_claude(&json, plan),
            },
            Err(_) => AccountUsage::Failed {
                error: "the usage service answered with something other than JSON".into(),
            },
        },
        Ok((401, _)) => AccountUsage::Expired,
        Ok((code, _)) => AccountUsage::Failed {
            error: format!("the usage service answered HTTP {code}"),
        },
        Err(err) => AccountUsage::Failed {
            error: format!("{err:#}"),
        },
    }
}

pub fn parse_claude(json: &Value, plan: Option<String>) -> Usage {
    let spec = [
        ("five_hour", 300, None),
        ("seven_day", 10_080, None),
        ("seven_day_opus", 10_080, Some("Opus")),
        ("seven_day_sonnet", 10_080, Some("Sonnet")),
    ];
    let windows: Vec<Window> = spec
        .iter()
        .filter_map(|(key, minutes, scope)| {
            let w = json.get(*key).filter(|w| w.is_object())?;
            Some(Window {
                minutes: *minutes,
                used_percent: w["utilization"].as_f64()?,
                resets_at: w["resets_at"].as_str().and_then(util::parse_utc),
                scope: scope.map(str::to_string),
            })
        })
        .collect();
    Usage {
        plan,
        limit_reached: windows.iter().any(|w| w.used_percent >= 100.0),
        windows,
        reset_vouchers: None,
        as_of: None,
    }
}

/// Exchange a saved Codex login's refresh token for new tokens, save them
/// in the account's snapshot right away (the old refresh token stops
/// working), and ask for usage with the new access token.
fn codex_refresh(
    ctx: &Ctx,
    p: &Provider,
    meta: &Meta,
    artifact: &str,
    auth_json: &[u8],
    url: &str,
    now: u64,
) -> Query {
    let Ok(mut auth) = serde_json::from_slice::<Value>(auth_json) else {
        return failed("the saved auth.json is not valid JSON");
    };
    let Some(refresh) = auth.pointer("/tokens/refresh_token").and_then(Value::as_str).filter(|t| !t.is_empty()) else {
        return Query::Done(AccountUsage::Expired);
    };
    let body = serde_json::json!({
        "client_id": CODEX_CLIENT_ID,
        "grant_type": "refresh_token",
        "refresh_token": refresh,
        "scope": "openid profile email",
    })
    .to_string();
    let headers = [("Content-Type", "application/json"), ("Accept", "application/json")];
    let fresh = match util::http_post(url, &headers, &body, TIMEOUT_SECS) {
        Ok((200, resp)) => match serde_json::from_slice::<Value>(&resp) {
            Ok(json) => json,
            Err(_) => return failed("the login service answered with something other than JSON"),
        },
        // invalid_grant, refresh_token_reused, …: only a new sign-in helps.
        Ok((400 | 401, resp)) => return relogin(&resp),
        Ok((code, resp)) => return failed(service_error(code, &resp)),
        Err(err) => return failed(format!("{err:#}")),
    };
    let Some(access) = fresh["access_token"].as_str() else {
        return failed("the login service did not return an access token");
    };
    let tokens = &mut auth["tokens"];
    tokens["access_token"] = Value::from(access);
    for key in ["refresh_token", "id_token"] {
        if let Some(value) = fresh[key].as_str() {
            tokens[key] = Value::from(value);
        }
    }
    auth["last_refresh"] = Value::from(util::iso_utc(now));
    let Ok(bytes) = serde_json::to_vec_pretty(&auth) else {
        return failed("could not write the refreshed login");
    };
    if let Err(err) = ops::save_account_artifact(ctx, p, &meta.name, artifact, &bytes) {
        return failed(format!("the login was refreshed but could not be saved: {err:#}"));
    }
    codex_query(&bytes, now)
}

fn codex_query(auth_json: &[u8], now: u64) -> Query {
    let Ok(auth) = serde_json::from_slice::<Value>(auth_json) else {
        return Query::Done(AccountUsage::Failed {
            error: "the saved auth.json is not valid JSON".into(),
        });
    };
    let Some(token) = auth
        .pointer("/tokens/access_token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
    else {
        return Query::Done(AccountUsage::Unavailable {
            reason: "not a ChatGPT login (API key logins have no usage limits to show)".into(),
        });
    };
    if util::jwt_number(token, "exp").is_some_and(|exp| exp <= now) {
        return Query::Done(AccountUsage::Expired);
    }
    Query::Codex {
        token: token.to_string(),
        account_id: auth
            .pointer("/tokens/account_id")
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

fn codex(url: &str, token: &str, account_id: Option<&str>) -> AccountUsage {
    let auth = format!("Bearer {token}");
    let mut headers = vec![
        ("Authorization", auth.as_str()),
        ("Accept", "application/json"),
        ("User-Agent", "aiom"),
    ];
    if let Some(id) = account_id {
        headers.push(("ChatGPT-Account-Id", id));
    }
    match util::http_get(url, &headers, TIMEOUT_SECS) {
        Ok((200, body)) => match serde_json::from_slice::<Value>(&body) {
            Ok(json) => {
                let mut usage = parse_codex(&json);
                if let Some(v) = usage.reset_vouchers.as_mut().filter(|v| v.available > 0) {
                    // The usage answer only counts vouchers; their expiry
                    // comes from the voucher list. Best effort.
                    let list = url.rsplit_once('/').map(|(base, _)| format!("{base}/rate-limit-reset-credits"));
                    if let Some(Ok((200, body))) = list.map(|u| util::http_get(&u, &headers, TIMEOUT_SECS)) {
                        if let Ok(json) = serde_json::from_slice::<Value>(&body) {
                            v.expires = voucher_expiry(&json);
                        }
                    }
                }
                AccountUsage::Ok { usage }
            }
            Err(_) => AccountUsage::Failed {
                error: "the usage service answered with something other than JSON".into(),
            },
        },
        Ok((401, _)) => AccountUsage::Expired,
        Ok((code, _)) => AccountUsage::Failed {
            error: format!("the usage service answered HTTP {code}"),
        },
        Err(err) => AccountUsage::Failed {
            error: format!("{err:#}"),
        },
    }
}

pub fn parse_codex(json: &Value) -> Usage {
    let limits = &json["rate_limit"];
    let windows = ["primary_window", "secondary_window"]
        .iter()
        .filter_map(|key| {
            let w = limits.get(*key).filter(|w| w.is_object())?;
            Some(Window {
                minutes: w["limit_window_seconds"].as_u64()? / 60,
                used_percent: w["used_percent"].as_f64()?,
                resets_at: w["reset_at"].as_u64(),
                scope: None,
            })
        })
        .collect();
    let credits = &json["rate_limit_reset_credits"];
    Usage {
        plan: json["plan_type"].as_str().map(str::to_string),
        windows,
        limit_reached: limits["limit_reached"].as_bool().unwrap_or(false),
        reset_vouchers: credits["available_count"].as_u64().map(|available| Vouchers {
            available,
            usable_now: credits["applicable_available_count"].as_u64().unwrap_or(0),
            expires: Vec::new(),
            as_of: None,
        }),
        as_of: None,
    }
}

/// Expiry times of the available vouchers in a voucher list, soonest first.
pub fn voucher_expiry(json: &Value) -> Vec<u64> {
    let mut expires: Vec<u64> = json["credits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["status"] == "available")
        .filter_map(|c| util::parse_utc(c["expires_at"].as_str()?))
        .collect();
    expires.sort_unstable();
    expires
}

/// "5h", "week", "30d": a short name for a window length.
pub fn window_name(minutes: u64) -> String {
    match minutes {
        0 => String::new(),
        10_080 => "week".into(),
        m if m % 1440 == 0 => format!("{}d", m / 1440),
        m if m % 60 == 0 => format!("{}h", m / 60),
        m => format!("{m}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn jwt(exp: u64) -> String {
        let b64 = |v: &Value| {
            const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
            let bytes = v.to_string().into_bytes();
            let mut out = String::new();
            for chunk in bytes.chunks(3) {
                let n = chunk.iter().fold(0u32, |n, &b| (n << 8) | b as u32) << (8 * (3 - chunk.len()));
                for i in 0..=chunk.len() {
                    out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
                }
            }
            out
        };
        format!("{}.{}.sig", b64(&json!({"alg": "none"})), b64(&json!({"exp": exp})))
    }

    #[test]
    fn parses_the_codex_answer() {
        let usage = parse_codex(&json!({
            "plan_type": "plus",
            "rate_limit": {
                "allowed": false,
                "limit_reached": true,
                "primary_window": {"used_percent": 12, "limit_window_seconds": 18000, "reset_at": 100},
                "secondary_window": {"used_percent": 100, "limit_window_seconds": 604800, "reset_at": 200}
            },
            "rate_limit_reset_credits": {"available_count": 3, "applicable_available_count": 1}
        }));
        assert_eq!(
            usage.reset_vouchers,
            Some(Vouchers { available: 3, usable_now: 1, expires: Vec::new(), as_of: None })
        );
        assert_eq!(usage.plan.as_deref(), Some("plus"));
        assert!(usage.limit_reached);
        assert_eq!(
            usage.windows,
            [
                Window { minutes: 300, used_percent: 12.0, resets_at: Some(100), scope: None },
                Window { minutes: 10_080, used_percent: 100.0, resets_at: Some(200), scope: None },
            ]
        );
        let empty = parse_codex(&json!({"plan_type": "free", "rate_limit": {"secondary_window": null}}));
        assert!(empty.windows.is_empty() && !empty.limit_reached);
        assert_eq!(empty.reset_vouchers, None);
    }

    #[test]
    fn expired_and_api_key_logins_are_not_queried() {
        let auth = json!({"tokens": {"access_token": jwt(1_000), "account_id": "acct"}}).to_string();
        assert!(matches!(codex_query(auth.as_bytes(), 999), Query::Codex { .. }));
        assert!(matches!(codex_query(auth.as_bytes(), 1_000), Query::Done(AccountUsage::Expired)));
        let key = json!({"OPENAI_API_KEY": "sk-test", "tokens": null}).to_string();
        assert!(matches!(
            codex_query(key.as_bytes(), 0),
            Query::Done(AccountUsage::Unavailable { .. })
        ));
    }

    #[test]
    fn reads_voucher_expiry() {
        let list = json!({"credits": [
            {"status": "available", "expires_at": "2026-12-12T21:49:57.693151Z"},
            {"status": "redeemed", "expires_at": "2026-11-25T00:00:00Z"},
            {"status": "available", "expires_at": "2026-11-30T20:19:03.889859Z"},
            {"status": "available", "expires_at": "not a time"}
        ]});
        assert_eq!(voucher_expiry(&list), [1_796_069_943, 1_797_112_197]);
        assert_eq!(util::parse_utc("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(util::parse_utc("2026-11-30T20:19:03+08:00"), None);
    }

    #[test]
    fn parses_the_claude_answer() {
        let usage = parse_claude(
            &json!({
                "five_hour": {"utilization": 50.0, "resets_at": "1970-01-01T01:00:00.44+00:00"},
                "seven_day": {"utilization": 100.0, "resets_at": "1970-01-02T00:00:00Z"},
                "seven_day_opus": null,
                "seven_day_sonnet": {"utilization": 3.5, "resets_at": null}
            }),
            Some("pro".into()),
        );
        assert_eq!(usage.plan.as_deref(), Some("pro"));
        assert!(usage.limit_reached);
        assert_eq!(
            usage.windows,
            [
                Window { minutes: 300, used_percent: 50.0, resets_at: Some(3600), scope: None },
                Window { minutes: 10_080, used_percent: 100.0, resets_at: Some(86_400), scope: None },
                Window { minutes: 10_080, used_percent: 3.5, resets_at: None, scope: Some("Sonnet".into()) },
            ]
        );
    }

    fn encrypt(plain: &[u8], key: &[u8; 16]) -> String {
        use aes::cipher::BlockEncryptMut;
        let mut blob = b"v10".to_vec();
        blob.extend(
            cbc::Encryptor::<aes::Aes128>::new(key.into(), &[b' '; 16].into())
                .encrypt_padded_vec_mut::<Pkcs7>(plain),
        );
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in blob.chunks(3) {
            let n = chunk.iter().fold(0u32, |n, &b| (n << 8) | b as u32) << (8 * (3 - chunk.len()));
            for i in 0..4 {
                out.push(if i <= chunk.len() { T[((n >> (18 - 6 * i)) & 63) as usize] as char } else { '=' });
            }
        }
        out
    }

    #[test]
    fn picks_a_live_profile_token_from_the_desktop_cache() {
        let key = safe_storage_key_from(b"peanuts");
        let cache = json!({
            "acct:a|o:c:https://api.anthropic.com:user:inference": {"token": "infer", "expiresAt": 9_000_000, "subscriptionType": "pro"},
            "acct:a|o:c:https://api.anthropic.com:user:profile": {"token": "old", "expiresAt": 1_000, "subscriptionType": "pro"},
            "acct:a|o:c:https://api.anthropic.com:user:inference user:profile": {"token": "good", "expiresAt": 5_000_000, "subscriptionType": "max"}
        });
        let snapshot = json!({"oauth:tokenCacheV2": encrypt(cache.to_string().as_bytes(), &key)}).to_string();
        match claude_desktop_query(snapshot.as_bytes(), &key, 2, None) {
            Query::Claude { token, plan, .. } => {
                assert_eq!(token, "good");
                assert_eq!(plan.as_deref(), Some("max"));
            }
            _ => panic!("expected a query"),
        }
        assert!(matches!(
            claude_desktop_query(snapshot.as_bytes(), &key, 10_000, None),
            Query::Done(AccountUsage::Expired)
        ));
        let other = safe_storage_key_from(b"another mac");
        assert!(matches!(
            claude_desktop_query(snapshot.as_bytes(), &other, 2, None),
            Query::Done(AccountUsage::Failed { .. })
        ));
    }

    #[test]
    fn desktop_token_keys_name_the_organization() {
        let key = "acct:11111111-aaaa-bbbb-cccc-000000000001|22222222-aaaa-bbbb-cccc-000000000002:33333333-aaaa-bbbb-cccc-000000000003:https://api.anthropic.com:user:inference user:profile";
        assert_eq!(desktop_org(key).as_deref(), Some("33333333-aaaa-bbbb-cccc-000000000003"));
        assert_eq!(desktop_org("acct:a|o:c:https://api.anthropic.com:user:profile").as_deref(), Some("c"));
        assert_eq!(desktop_org("no organization here"), None);
        assert_eq!(desktop_org("acct:a|client:https://x"), None, "not an id");
    }

    #[test]
    fn claude_free_resets() {
        let at = |s: &str| util::parse_utc(s).unwrap();
        let json = json!({"cedar_ember": {"eligible": true, "grants": [
            {"id": "full-reset-2611", "resets_left": 1, "ends_at": "2026-12-10T22:00:00+00:00", "usable_now": true, "paused": false},
            {"id": "spent", "resets_left": 0, "ends_at": "2026-12-20T00:00:00+00:00", "usable_now": true},
            {"id": "two", "resets_left": 2, "ends_at": "2026-12-01T00:00:00+00:00", "usable_now": false},
            {"id": "over", "resets_left": 1, "ends_at": "2026-11-01T00:00:00+00:00", "usable_now": true}
        ]}});
        let now = at("2026-11-20T00:00:00Z");
        let v = parse_claude_resets(&json, 42, now).unwrap();
        assert_eq!(v.available, 3);
        assert_eq!(v.usable_now, 1);
        assert_eq!(v.expires, [at("2026-12-01T00:00:00Z"), at("2026-12-01T00:00:00Z"), at("2026-12-10T22:00:00Z")]);
        assert_eq!(v.as_of, Some(42));
        // A paused grant counts, but cannot be used now.
        let paused = json!({"cedar_ember": {"eligible": true, "grants": [
            {"resets_left": 1, "ends_at": "2026-12-10T22:00:00Z", "usable_now": true, "paused": true}]}});
        assert_eq!(parse_claude_resets(&paused, 0, now).unwrap().usable_now, 0);
        // What the OAuth endpoint answers, and answers without the field.
        let surface = json!({"cedar_ember": {"eligible": false, "ineligible_reason": "surface", "grants": []}});
        assert_eq!(parse_claude_resets(&surface, 0, now), None);
        assert_eq!(parse_claude_resets(&json!({"cedar_ember": null}), 0, now), None);
    }

    #[test]
    fn claude_code_credentials() {
        let creds = json!({"claudeAiOauth": {"accessToken": "t", "expiresAt": 5_000, "subscriptionType": "max"}}).to_string();
        assert!(matches!(claude_code_query(creds.as_bytes(), 4), Query::Claude { .. }));
        assert!(matches!(claude_code_query(creds.as_bytes(), 5), Query::Done(AccountUsage::Expired)));
    }

    #[test]
    fn names_windows() {
        assert_eq!(window_name(300), "5h");
        assert_eq!(window_name(10_080), "week");
        assert_eq!(window_name(43_200), "30d");
        assert_eq!(window_name(90), "90m");
    }
}
