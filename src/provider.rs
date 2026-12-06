//! Provider definitions: which artifacts make up a login for each AI CLI,
//! how to tell which account is logged in, and how to start a fresh login.
//!
//! Built-in: Claude Code, the Claude desktop app, Codex, Antigravity,
//! Grok, Grok Bot, Grok Build, OpenCode. More can be
//! declared (or a built-in overridden) in `<data dir>/providers.toml`.

use crate::artifact::Artifact;
use crate::chromium;
use crate::ctx::Ctx;
use crate::util::{json_get, jwt_claim};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Provider {
    pub id: String,
    pub name: String,
    /// Executable looked up on PATH to report whether the CLI is installed.
    pub binary: Option<String>,
    /// Command that starts the CLI's own login flow.
    pub login: Option<Vec<String>>,
    /// Shell command that installs the CLI, shown when it is missing.
    pub install: Option<String>,
    /// Set for a desktop app whose login lives in its own files: the app is
    /// quit before those files are replaced and started again afterwards.
    pub app: Option<AppInfo>,
    /// Command of a CLI that uses the desktop app's login (Antigravity's
    /// `agy`). It keeps the login in memory and may write it back, so the
    /// user is told to close it before a switch; aiom does not stop it.
    pub shared_cli: Option<String>,
    pub artifacts: Vec<Artifact>,
    /// Tried in order; the first that yields a value names the live account.
    /// Used to tell accounts apart, so it must be stable.
    pub identity: Vec<IdentitySource>,
    /// Tried in order for a friendlier name to show (an email) when the
    /// identity is an opaque id. Display only: it may be unavailable at
    /// times, so it is never used to tell accounts apart.
    pub label: Vec<IdentitySource>,
    /// Where to look up how much of the account's quota is used, if known.
    pub usage: Option<UsageApi>,
    /// A background server of the CLI that keeps the login in memory; it is
    /// stopped while the login is swapped and started again afterwards.
    pub service: Option<ServiceInfo>,
    pub builtin: bool,
}

#[derive(Debug, Clone)]
pub struct ServiceInfo {
    /// What to call it in messages.
    pub name: String,
    /// JSON file the running service registers itself in, with its `pid`.
    pub registration: PathBuf,
    pub stop: Vec<String>,
    pub start: Vec<String>,
    /// Other places the command's program may be, for a machine that has
    /// only an app bundling its own copy of the CLI.
    pub fallbacks: Vec<PathBuf>,
}

impl ServiceInfo {
    /// The process id of the registered service, if one is registered.
    pub fn registered_pid(&self) -> Option<u32> {
        let json: Value = serde_json::from_str(&fs::read_to_string(&self.registration).ok()?).ok()?;
        json.get("pid")?.as_u64().and_then(|pid| u32::try_from(pid).ok())
    }
}

/// A service that reports an account's usage limits.
#[derive(Debug, Clone)]
pub enum UsageApi {
    /// ChatGPT's Codex usage endpoint. The credentials are the JSON artifact
    /// `artifact`, holding `tokens.access_token` and `tokens.account_id`.
    Codex { artifact: String },
    /// Anthropic's OAuth usage endpoint, with the token of Claude Code's
    /// credentials JSON (`claudeAiOauth`): the first of `artifacts` present.
    ClaudeCode { artifacts: Vec<String> },
    /// Anthropic's OAuth usage endpoint, with a token from Claude Desktop's
    /// token cache (`artifact`, a json-keys artifact), which Electron's
    /// safeStorage encrypts with a key kept in the keychain.
    ClaudeDesktop {
        artifact: String,
        keychain_service: String,
        keychain_account: String,
        /// The app's HTTP cache, where its usage page left the account's
        /// free limit resets (read offline).
        cache_dir: PathBuf,
    },
    /// Asked of the running Antigravity on this Mac: its language server's
    /// GetUserStatus, reached through the registration it writes in
    /// `daemon_dir` (port and local CSRF token). When the app is closed, its
    /// CLI (`shared_cli`) is asked instead. Only the account signed in to
    /// Antigravity right now can be checked.
    AntigravityLocal { daemon_dir: PathBuf },
    /// Grok's billing summary, with the token in `auth.json` (`artifact`).
    Grok { artifact: String },
    /// The weekly usage Grok Bot caches per account in its persistence
    /// folder `dir`; read offline, keyed by the account's identity.
    GrokBotCache { dir: PathBuf },
    /// OpenCode Go allowance and Console budgets, with the OpenCode Console
    /// login found in the saved database rows (`artifact`).
    OpenCode { artifact: String },
    /// Only the plan Grok Build recorded with its login, in the saved
    /// `cursorAuth/` rows (`artifact`). How much is used is asked of the
    /// service with request signatures only the app makes, so it is not
    /// shown. Offline.
    GrokBuildPlan { artifact: String },
}

#[derive(Debug, Clone)]
pub struct AppInfo {
    /// macOS bundle identifier, used to find, quit and start the app.
    pub bundle_id: String,
    /// Name to show, e.g. "Claude".
    pub name: String,
    /// Where the app may be installed.
    pub paths: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub enum IdentitySource {
    /// A string at a dotted key in a JSON file.
    JsonString { path: PathBuf, key: String },
    /// A claim inside a JWT stored at a dotted key in a JSON file.
    JwtClaim {
        path: PathBuf,
        key: String,
        claim: String,
    },
    /// A fixed label when a dotted key holds a non-empty string (e.g. an API key).
    Present {
        path: PathBuf,
        key: String,
        label: String,
    },
    /// The email that a Chromium IndexedDB cache stores next to an account
    /// id, as the claude.ai web app does for its account object. The id is
    /// read from `id_key` in the JSON file `id_path`.
    CachedEmail {
        dir: PathBuf,
        id_path: PathBuf,
        id_key: String,
    },
    /// A string at `key` inside the first object-valued entry of a JSON
    /// file whose top-level keys vary (Grok keys its login by issuer).
    JsonAnyChild { path: PathBuf, key: String },
    /// The first text an SQL query on the SQLite database `path` returns.
    SqliteText { path: PathBuf, sql: String },
    /// For labels: the email at `email_key` of a JSON file, but only while
    /// the id at `id_key` of the same file is the account's identity, so a
    /// file the app has not brought up to date names no one.
    MatchingEmail {
        path: PathBuf,
        id_key: String,
        email_key: String,
    },
    /// The email in Grok Bot's account profile: `cursor-accounts` in the
    /// JSON file `path` names the active account, whose profile Electron's
    /// safeStorage encrypted with the key kept in the keychain item
    /// `service` / `account`.
    GrokBotEmail {
        path: PathBuf,
        service: String,
        account: String,
    },
    /// A string at a dotted key of JSON kept in a keychain item. Values that
    /// go-keyring wrote as `go-keyring-base64:…` are decoded first.
    KeychainJson {
        service: String,
        account: String,
        key: String,
    },
}

/// The text of a keychain value: go-keyring stores some values as
/// `go-keyring-base64:` followed by base64.
pub fn keychain_text(raw: &str) -> Option<String> {
    match raw.strip_prefix("go-keyring-base64:") {
        Some(encoded) => String::from_utf8(crate::util::b64url_decode(encoded.trim())?).ok(),
        None => Some(raw.to_string()),
    }
}

impl IdentitySource {
    fn resolve(&self, ctx: &Ctx) -> Option<String> {
        let (path, key) = match self {
            IdentitySource::GrokBotEmail { path, service, account } => {
                return grok_bot_email(ctx, &fs::read(path).ok()?, service, account);
            }
            IdentitySource::SqliteText { path, sql } => {
                return crate::sqlite_rows::query_text(path, sql);
            }
            // Needs the identity to compare with: see `Provider::live_label`.
            IdentitySource::MatchingEmail { .. } => return None,
            IdentitySource::JsonAnyChild { path, key } => {
                let root: Value = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
                return root.as_object()?.values().find_map(|child| {
                    let value = json_get(child, key)?.as_str()?.trim();
                    (!value.is_empty()).then(|| value.to_string())
                });
            }
            IdentitySource::KeychainJson {
                service,
                account,
                key,
            } => {
                let raw = ctx.secrets.get(service, account).ok()??;
                let root: Value = serde_json::from_str(&keychain_text(&raw)?).ok()?;
                let value = json_get(&root, key)?.as_str()?.trim();
                return (!value.is_empty()).then(|| value.to_string());
            }
            IdentitySource::JsonString { path, key }
            | IdentitySource::JwtClaim { path, key, .. }
            | IdentitySource::Present { path, key, .. } => (path, key),
            IdentitySource::CachedEmail {
                dir,
                id_path,
                id_key,
            } => {
                let root: Value =
                    serde_json::from_str(&fs::read_to_string(id_path).ok()?).ok()?;
                let id = json_get(&root, id_key)?.as_str()?.trim();
                return cached_email(dir, id);
            }
        };
        let root: Value = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
        let value = json_get(&root, key)?.as_str()?.trim();
        if value.is_empty() {
            return None;
        }
        match self {
            IdentitySource::JsonString { .. } => Some(value.to_string()),
            IdentitySource::JwtClaim { claim, .. } => jwt_claim(value, claim),
            IdentitySource::Present { label, .. } => Some(label.clone()),
            IdentitySource::CachedEmail { .. }
            | IdentitySource::KeychainJson { .. }
            | IdentitySource::JsonAnyChild { .. }
            | IdentitySource::GrokBotEmail { .. }
            | IdentitySource::SqliteText { .. }
            | IdentitySource::MatchingEmail { .. } => {
                unreachable!("returned above")
            }
        }
    }
}

/// Read a LEB128 varint, as V8 uses for string lengths.
fn read_varint(bytes: &[u8], at: &mut usize) -> Option<usize> {
    let mut value: usize = 0;
    for shift in (0..35).step_by(7) {
        let byte = *bytes.get(*at)?;
        *at += 1;
        value |= usize::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// Read a V8 serialised one-byte string (tag `"`, varint length, bytes).
fn read_v8_string<'a>(bytes: &'a [u8], at: &mut usize) -> Option<&'a [u8]> {
    if *bytes.get(*at)? != b'"' {
        return None;
    }
    *at += 1;
    let len = read_varint(bytes, at)?;
    let end = at.checked_add(len)?;
    let text = bytes.get(*at..end)?;
    *at = end;
    Some(text)
}

/// Look for `uuid: <id>, email_address: <email>` in a Chromium IndexedDB
/// folder, as the claude.ai web app caches its account object. Values there
/// are V8-serialised and may be Snappy-compressed, inside LevelDB logs or
/// tables, or moved into blob files; `chromium::readable_parts` undoes all
/// that. Returns `None` when no such record can be read, and the caller then
/// shows the account id instead.
pub(crate) fn cached_email(dir: &Path, id: &str) -> Option<String> {
    let needle = email_needle(id)?;
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for entry in fs::read_dir(&next).ok()?.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                files.push(path);
            }
        }
    }
    // Newest data first: LevelDB log files carry the latest writes, and
    // higher file numbers are newer.
    files.sort_by_key(|p| {
        let is_log = p.extension().is_some_and(|e| e == "log");
        (std::cmp::Reverse(is_log), std::cmp::Reverse(p.clone()))
    });
    files
        .iter()
        .flat_map(|file| chromium::readable_parts(file))
        .find_map(|part| email_after(&part, &needle))
}

/// The V8 one-byte string encoding of an account id, as it appears just
/// before `email_address` in the cached account object.
fn email_needle(id: &str) -> Option<Vec<u8>> {
    if id.is_empty() || id.len() > 127 {
        return None;
    }
    let mut needle = vec![b'"', id.len() as u8];
    needle.extend_from_slice(id.as_bytes());
    Some(needle)
}

/// The plausible email in `email_address: "..."` right after `needle`.
fn email_after(bytes: &[u8], needle: &[u8]) -> Option<String> {
    let mut from = 0;
    while let Some(pos) = chromium::find_bytes(&bytes[from..], needle) {
        let mut at = from + pos + needle.len();
        from += pos + 1;
        if read_v8_string(bytes, &mut at) != Some(b"email_address".as_slice()) {
            continue;
        }
        let Some(email) = read_v8_string(bytes, &mut at) else { continue };
        let Ok(email) = std::str::from_utf8(email) else { continue };
        let plausible = email.len() <= 254
            && email.contains('@')
            && !email.starts_with('@')
            && !email.ends_with('@')
            && email.bytes().all(|b| b.is_ascii_graphic());
        if plausible {
            return Some(email.to_string());
        }
    }
    None
}

impl Provider {
    /// Who is logged in right now, if the provider's files say.
    pub fn live_identity(&self, ctx: &Ctx) -> Option<String> {
        self.identity.iter().find_map(|s| s.resolve(ctx))
    }

    /// A friendlier name for the live account (an email), when there is one.
    pub fn live_label(&self, ctx: &Ctx) -> Option<String> {
        let mut identity: Option<Option<String>> = None;
        self.label.iter().find_map(|source| match source {
            IdentitySource::MatchingEmail { path, id_key, email_key } => {
                let id = identity.get_or_insert_with(|| self.live_identity(ctx)).clone()?;
                let root: Value = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
                matching_email(&root, id_key, email_key, &id)
            }
            other => other.resolve(ctx),
        })
    }

    /// The identity of a saved account, read from its snapshot the way
    /// `live_identity` reads the live files (for sources that are a JSON
    /// value of a saved file, JSON keys or keychain item). `None` when the
    /// snapshot does not tell.
    pub fn saved_identity(&self, snapshot: impl Fn(&str) -> Option<Vec<u8>>) -> Option<String> {
        self.identity.iter().find_map(|source| {
            let (artifact, key) = match source {
                IdentitySource::JsonString { path, key } => {
                    let art = self.artifacts.iter().find(|a| match &a.kind {
                        crate::artifact::Kind::File { path: p } => p == path,
                        crate::artifact::Kind::JsonKeys { path: p, .. } => p == path,
                        _ => false,
                    })?;
                    (art, key)
                }
                IdentitySource::KeychainJson { service, account, key } => {
                    let art = self.artifacts.iter().find(|a| {
                        matches!(&a.kind, crate::artifact::Kind::Keychain { service: s, account: c } if s == service && c == account)
                    })?;
                    (art, key)
                }
                _ => return None,
            };
            let bytes = snapshot(&artifact.id)?;
            let text = keychain_text(std::str::from_utf8(&bytes).ok()?)?;
            let root: Value = serde_json::from_str(&text).ok()?;
            let value = json_get(&root, key)?.as_str()?.trim();
            (!value.is_empty()).then(|| value.to_string())
        })
    }

    /// The same label, read from a saved account instead of the live files.
    /// `snapshot` returns the saved content of an artifact by id; `identity`
    /// is the saved account's identity.
    pub fn saved_label(
        &self,
        ctx: &Ctx,
        identity: &str,
        snapshot: impl Fn(&str) -> Option<Vec<u8>>,
    ) -> Option<String> {
        self.label.iter().find_map(|source| {
            if let IdentitySource::MatchingEmail { path, id_key, email_key } = source {
                let artifact = self.artifacts.iter().find(|a| match &a.kind {
                    crate::artifact::Kind::File { path: p } => p == path,
                    crate::artifact::Kind::JsonKeys { path: p, .. } => p == path,
                    _ => false,
                })?;
                let root: Value = serde_json::from_slice(&snapshot(&artifact.id)?).ok()?;
                return matching_email(&root, id_key, email_key, identity);
            }
            if let IdentitySource::GrokBotEmail { path, service, account } = source {
                let artifact = self.artifacts.iter().find(|a| {
                    matches!(&a.kind, crate::artifact::Kind::JsonKeys { path: p, .. } if p == path)
                })?;
                return grok_bot_email(ctx, &snapshot(&artifact.id)?, service, account);
            }
            let IdentitySource::CachedEmail { dir, .. } = source else {
                return None;
            };
            let artifact = self.artifacts.iter().find(|a| {
                matches!(&a.kind, crate::artifact::Kind::Dir { path } if path == dir)
            })?;
            let packed = snapshot(&artifact.id)?;
            let mut files = crate::artifact::packed_files(&packed)?;
            files.sort_by_key(|(name, _)| {
                (std::cmp::Reverse(name.ends_with(".log")), std::cmp::Reverse(name.clone()))
            });
            let needle = email_needle(identity)?;
            files
                .into_iter()
                .flat_map(|(name, data)| chromium::readable_parts_of(&name, data.to_vec()))
                .find_map(|part| email_after(&part, &needle))
        })
    }

    /// Where the provider's CLI or app is installed, if it is.
    pub fn installed_path(&self, ctx: &Ctx) -> Option<PathBuf> {
        if let Some(found) = self
            .binary
            .as_deref()
            .and_then(|b| crate::util::find_in_path(b, ctx.var("PATH")))
        {
            return Some(found);
        }
        self.app
            .as_ref()
            .and_then(|app| app.paths.iter().find(|p| p.exists()).cloned())
    }

    /// Where the CLI sharing the app's login is installed, if it is.
    pub fn shared_cli_path(&self, ctx: &Ctx) -> Option<PathBuf> {
        crate::util::find_in_path(self.shared_cli.as_deref()?, ctx.var("PATH"))
    }

    /// Whether the user has that CLI open (aiom's own usage lookup, which
    /// runs it for a moment, does not count).
    pub fn shared_cli_running(&self, ctx: &Ctx) -> bool {
        self.shared_cli.as_deref().is_some_and(|name| {
            ctx.apps.pids_named(name).into_iter().any(|pid| !crate::usage::is_own_cli(pid))
        })
    }

    /// Whether the login happens inside the desktop app (there is no CLI
    /// login command), rather than the app merely sharing the CLI's login.
    pub fn login_in_app(&self) -> bool {
        self.app.is_some() && self.login.is_none()
    }

    /// Whether the provider's desktop app is installed, if it has one.
    pub fn app_installed(&self) -> bool {
        self.app
            .as_ref()
            .is_some_and(|app| app.paths.iter().any(|p| p.exists()))
    }

    pub fn logged_in(&self, ctx: &Ctx) -> bool {
        self.artifacts
            .iter()
            .any(|a| a.primary && a.exists_live(ctx))
    }
}

fn json_string(path: &Path, key: &str) -> IdentitySource {
    IdentitySource::JsonString {
        path: path.to_path_buf(),
        key: key.to_string(),
    }
}

fn jwt(path: &Path, key: &str, claim: &str) -> IdentitySource {
    IdentitySource::JwtClaim {
        path: path.to_path_buf(),
        key: key.to_string(),
        claim: claim.to_string(),
    }
}

fn command(parts: &[&str]) -> Option<Vec<String>> {
    Some(parts.iter().map(|p| p.to_string()).collect())
}

/// Claude Code. On macOS the OAuth tokens live in the login keychain; on
/// other systems (or when the keychain is unavailable) in
/// `.credentials.json`. The account profile shown in the UI is the
/// `oauthAccount` key of `.claude.json`, which also holds unrelated state.
fn claude(ctx: &Ctx) -> Provider {
    let custom_dir = ctx.var("CLAUDE_CONFIG_DIR").map(PathBuf::from);
    let config_dir = custom_dir.clone().unwrap_or_else(|| ctx.home.join(".claude"));
    let state_file = match &custom_dir {
        Some(dir) => dir.join(".claude.json"),
        None => ctx.home.join(".claude.json"),
    };
    let mut artifacts = Vec::new();
    if ctx.keychain {
        artifacts.push(Artifact::keychain(
            "keychain-credentials",
            "Claude Code-credentials",
            &ctx.user,
            true,
        ));
    }
    artifacts.push(Artifact::file(
        "credentials.json",
        config_dir.join(".credentials.json"),
        true,
    ));
    // `oauthAccount` is shared with the Claude Code built into Claude
    // Desktop, which writes Desktop's own account there. Saved only while
    // it is about this login's account, and left alone when an account
    // saved without it is restored.
    artifacts.push(
        Artifact::json_keys("claude.json-account", state_file.clone(), &["oauthAccount"], false)
            .belonging_to(&["oauthAccount.accountUuid", "oauthAccount.emailAddress"])
            .kept_when_absent(),
    );
    // The account is the one the credentials themselves name (current
    // Claude Code records `accountUuid` beside the tokens). `.claude.json`
    // can lag behind a new sign-in, so its email is only a fallback for
    // credentials that predate that field.
    let mut identity = Vec::new();
    if ctx.keychain {
        identity.push(IdentitySource::KeychainJson {
            service: "Claude Code-credentials".into(),
            account: ctx.user.clone(),
            key: "claudeAiOauth.accountUuid".into(),
        });
    }
    identity.push(json_string(&config_dir.join(".credentials.json"), "claudeAiOauth.accountUuid"));
    identity.push(json_string(&state_file, "oauthAccount.emailAddress"));
    Provider {
        id: "claude".into(),
        name: "Claude Code".into(),
        binary: Some("claude".into()),
        login: command(&["claude", "auth", "login"]),
        install: Some("npm install -g @anthropic-ai/claude-code".into()),
        app: None,
        shared_cli: None,
        artifacts,
        identity,
        // The email `.claude.json` records, while it is still about the
        // account the credentials belong to.
        label: vec![IdentitySource::MatchingEmail {
            path: state_file.clone(),
            id_key: "oauthAccount.accountUuid".into(),
            email_key: "oauthAccount.emailAddress".into(),
        }],
        usage: Some(UsageApi::ClaudeCode {
            artifacts: vec!["keychain-credentials".into(), "credentials.json".into()],
        }),
        service: None,
        builtin: true,
    }
}

/// The Claude desktop app (macOS). It keeps its login in its own data
/// folder, separate from the Claude Code CLI: encrypted OAuth tokens in
/// `config.json`, the claude.ai session cookie in `Cookies`, and the web
/// app's local storage. Everything is encrypted with a key from the login
/// keychain ("Claude Safe Storage") that is the same for every account on
/// this Mac, so swapping the files swaps the account. The app must be closed
/// while that happens.
fn claude_desktop(ctx: &Ctx) -> Provider {
    let dir = ctx
        .home
        .join("Library")
        .join("Application Support")
        .join("Claude");
    let config = dir.join("config.json");
    Provider {
        id: "claude-desktop".into(),
        name: "Claude Desktop".into(),
        binary: None,
        login: None,
        install: None,
        app: Some(AppInfo {
            bundle_id: "com.anthropic.claudefordesktop".into(),
            name: "Claude".into(),
            paths: vec![
                PathBuf::from("/Applications/Claude.app"),
                ctx.home.join("Applications").join("Claude.app"),
            ],
        }),
        shared_cli: None,
        artifacts: vec![
            Artifact::json_keys(
                "config-oauth",
                config.clone(),
                &["oauth:tokenCacheV2", "oauth:tokenCache"],
                true,
            ),
            Artifact::json_keys("config-account", config.clone(), &["lastKnownAccountUuid"], false),
            Artifact::file("Cookies", dir.join("Cookies"), false),
            Artifact::dir("local-storage", dir.join("Local Storage"), false),
            Artifact::dir("session-storage", dir.join("Session Storage"), false),
            Artifact::dir("indexeddb", dir.join("IndexedDB"), false),
            Artifact::dir("webstorage", dir.join("WebStorage"), false),
        ],
        identity: vec![json_string(&config, "lastKnownAccountUuid")],
        label: vec![IdentitySource::CachedEmail {
            dir: dir.join("IndexedDB"),
            id_path: config.clone(),
            id_key: "lastKnownAccountUuid".into(),
        }],
        usage: Some(UsageApi::ClaudeDesktop {
            artifact: "config-oauth".into(),
            keychain_service: "Claude Safe Storage".into(),
            keychain_account: "Claude Key".into(),
            cache_dir: dir.join("Cache").join("Cache_Data"),
        }),
        service: None,
        builtin: true,
    }
}

/// The Codex desktop app (installed as ChatGPT.app, formerly Codex.app). It
/// runs its own Codex app server, which reads the same `auth.json` and keeps
/// the login in memory, so it is closed while that file is swapped.
fn codex_app(ctx: &Ctx) -> AppInfo {
    let paths: Vec<PathBuf> = ["ChatGPT.app", "Codex.app"]
        .iter()
        .flat_map(|app| {
            [
                PathBuf::from("/Applications").join(app),
                ctx.home.join("Applications").join(app),
            ]
        })
        .collect();
    let name = paths
        .iter()
        .find(|p| p.exists())
        .and_then(|p| p.file_stem())
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "ChatGPT".into());
    AppInfo {
        bundle_id: "com.openai.codex".into(),
        name,
        paths,
    }
}

/// OpenAI Codex (CLI and desktop app): everything is in `$CODEX_HOME/auth.json`.
fn codex(ctx: &Ctx) -> Provider {
    let home = ctx.dir_from("CODEX_HOME", ctx.home.join(".codex"));
    let auth = home.join("auth.json");
    Provider {
        id: "codex".into(),
        name: "Codex".into(),
        binary: Some("codex".into()),
        login: command(&["codex", "login"]),
        install: Some("npm install -g @openai/codex".into()),
        app: Some(codex_app(ctx)),
        shared_cli: None,
        artifacts: vec![Artifact::file("auth.json", auth.clone(), true)],
        identity: vec![
            json_string(&auth, "email"),
            jwt(&auth, "tokens.id_token", "email"),
            IdentitySource::Present {
                path: auth.clone(),
                key: "OPENAI_API_KEY".into(),
                label: "API key".into(),
            },
        ],
        label: Vec::new(),
        usage: Some(UsageApi::Codex {
            artifact: "auth.json".into(),
        }),
        service: None,
        builtin: true,
    }
}

/// Google Antigravity: the desktop app and its CLI (`agy`), which share one
/// login. The Go backend of both keeps the Google login
/// in the keychain item `gemini` / `antigravity` (JSON with the OAuth token
/// and `id_token_email`, base64 in go-keyring's format). The app also notes
/// the last login's name in `app_storage.json` and a per-user scope in
/// `credential-user-scope`. The app and its language server hold the login
/// in memory, so the app is quit while these are swapped. Without keychain
/// access there is nothing to manage.
fn antigravity(ctx: &Ctx) -> Provider {
    let dir = ctx.home.join("Library/Application Support/Antigravity");
    let mut artifacts = Vec::new();
    if ctx.keychain {
        artifacts.push(Artifact::keychain("keychain-login", "gemini", "antigravity", true));
    }
    artifacts.push(Artifact::json_keys(
        "app-storage-login",
        dir.join("app_storage.json"),
        &[
            "agy\\.onboarding\\.lastLoginUsername",
            "agy\\.onboarding\\.lastLoginIsGcpTos",
        ],
        false,
    ));
    artifacts.push(Artifact::file(
        "credential-user-scope",
        dir.join("credential-user-scope"),
        false,
    ));
    Provider {
        id: "antigravity".into(),
        name: "Antigravity".into(),
        binary: None,
        login: None,
        install: None,
        app: Some(AppInfo {
            bundle_id: "com.google.antigravity".into(),
            name: "Antigravity".into(),
            paths: vec![
                PathBuf::from("/Applications/Antigravity.app"),
                ctx.home.join("Applications").join("Antigravity.app"),
            ],
        }),
        shared_cli: Some("agy".into()),
        artifacts,
        identity: vec![IdentitySource::KeychainJson {
            service: "gemini".into(),
            account: "antigravity".into(),
            key: "id_token_email".into(),
        }],
        label: Vec::new(),
        usage: Some(UsageApi::AntigravityLocal {
            daemon_dir: ctx.home.join(".gemini/antigravity/daemon"),
        }),
        service: None,
        builtin: true,
    }
}

/// Electron safeStorage keys read from the keychain, once per process for
/// each item (macOS may ask the user each time it is read). A refused or
/// missing item is remembered too, so the user is not asked again.
fn safe_storage_key_cached(ctx: &Ctx, service: &str, account: &str) -> Option<[u8; 16]> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    /// (home, keychain service, keychain account) -> key, or None if refused.
    type Keys = HashMap<(PathBuf, String, String), Option<[u8; 16]>>;
    static KEYS: OnceLock<Mutex<Keys>> = OnceLock::new();
    let slot = (ctx.home.clone(), service.to_string(), account.to_string());
    let mut keys = KEYS.get_or_init(Default::default).lock().ok()?;
    *keys.entry(slot).or_insert_with(|| {
        let password = ctx.secrets.get(service, account).ok()??;
        Some(crate::usage::safe_storage_key_from(password.as_bytes()))
    })
}

/// The email at `email_key` when the id at `id_key` is `identity`.
fn matching_email(root: &Value, id_key: &str, email_key: &str, identity: &str) -> Option<String> {
    let id = json_get(root, id_key)?.as_str()?.trim();
    if !id.eq_ignore_ascii_case(identity) {
        return None;
    }
    let email = json_get(root, email_key)?.as_str()?.trim();
    (!email.is_empty()).then(|| email.to_string())
}

/// The first thing in `bytes` that looks like an email address.
pub fn find_email(bytes: &[u8]) -> Option<String> {
    let ok = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-');
    bytes.iter().enumerate().filter(|(_, &b)| b == b'@').find_map(|(at, _)| {
        let start = (0..at).rev().take_while(|&i| ok(bytes[i])).last()?;
        let end = (at + 1..bytes.len()).take_while(|&i| ok(bytes[i])).last()? + 1;
        let email = std::str::from_utf8(&bytes[start..end]).ok()?.trim_matches('.');
        let (local, domain) = email.split_once('@')?;
        (!local.is_empty() && domain.contains('.') && !domain.ends_with('.')).then(|| email.to_string())
    })
}

/// The email of the active account in a JSON file holding Grok Bot's
/// `cursor-accounts` (the live `sand-secrets.json` or a saved snapshot).
fn grok_bot_email(ctx: &Ctx, json: &[u8], service: &str, account: &str) -> Option<String> {
    let root: Value = serde_json::from_slice(json).ok()?;
    let accounts: Value = serde_json::from_str(root.get("cursor-accounts")?.as_str()?).ok()?;
    let active = accounts.get("active")?.as_str()?;
    let profile = accounts
        .pointer(&format!("/accounts/{active}/cursor-account-profile"))?
        .as_str()?;
    let blob = crate::util::b64url_decode(profile)?;
    let key = safe_storage_key_cached(ctx, service, account)?;
    find_email(&crate::usage::safe_storage_decrypt(&blob, &key)?)
}

/// RFC 4648 base32 in lower case without padding, as Grok Bot names the
/// files of its persistence folder.
pub fn base32_lower(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = String::new();
    let (mut buffer, mut bits) = (0u32, 0u32);
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((buffer >> bits) & 31) as usize] as char);
        }
        buffer &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(ALPHABET[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// The file Grok Bot keeps one value of its client state in.
pub fn grok_bot_slice(dir: &std::path::Path, name: &str) -> PathBuf {
    dir.join(format!("{}.blob", base32_lower(name.as_bytes())))
}

/// Grok Bot (desktop app; built on Anysphere's "sand" client). The login
/// is the plain `cursor-accounts` entry of `sand-secrets.json` (tokens per
/// account scope, plus which one is active); the device's machine id and
/// local file key beside it are left alone, so the Mac stays one device.
/// The active account id is the `account-slot` slice; per-account state
/// (including a weekly usage cache) lives in slices named after the
/// account, which are left in place. The app is quit while swapping.
fn grok_bot(ctx: &Ctx) -> Provider {
    let dir = ctx.home.join("Library/Application Support/Grok Bot");
    let persistence = dir.join("sand-client-persistence");
    let slot = grok_bot_slice(&persistence, "sand.client.slice.client-meta.account-slot");
    let dot = ctx.home.join(".grokbot");
    Provider {
        id: "grok-bot".into(),
        name: "Grok Bot".into(),
        binary: None,
        login: None,
        install: None,
        app: Some(AppInfo {
            bundle_id: "com.anysphere.sand".into(),
            name: "Grok Bot".into(),
            paths: vec![
                PathBuf::from("/Applications/Grok Bot.app"),
                ctx.home.join("Applications").join("Grok Bot.app"),
            ],
        }),
        shared_cli: None,
        artifacts: vec![
            Artifact::json_keys("sand-accounts", dir.join("sand-secrets.json"), &["cursor-accounts"], true),
            Artifact::file("account-slot", slot.clone(), false),
            Artifact::file("gateway-descriptor", dir.join("gateway-descriptor.json"), false),
            Artifact::file("Cookies", dir.join("Cookies"), false),
            Artifact::json_keys(
                "grokbot-settings-account",
                dot.join("settings.json"),
                &["activeAccountScope", "hasSeenOnboardingAccountScope"],
                false,
            ),
            Artifact::file(
                "local-exec-credential",
                dot.join("local-exec-daemon-credential.json"),
                false,
            ),
        ],
        identity: vec![json_string(&slot, "value")],
        label: vec![IdentitySource::GrokBotEmail {
            path: dir.join("sand-secrets.json"),
            service: "Grok Bot Safe Storage".into(),
            account: "Grok Bot Key".into(),
        }],
        usage: Some(UsageApi::GrokBotCache { dir: persistence }),
        service: None,
        builtin: true,
    }
}

/// The account Grok Build is signed in to: the auth id of its cached
/// profile (`grok|user_…`), else the one its membership was looked up for.
const GROK_BUILD_IDENTITY_SQL: &str = "SELECT coalesce(
    (SELECT json_extract(CAST(value AS TEXT), '$.authId') FROM ItemTable
      WHERE key = 'cursorAuth/cachedScopedProfile'),
    (SELECT CAST(value AS TEXT) FROM ItemTable WHERE key = 'cursorAuth/stripeMembershipAuthId'))";

/// Grok Build (xAI's build of the Cursor editor; it keeps Cursor's bundle
/// id and data folders). The login is the `cursorAuth/…` rows of the
/// key-value table in `state.vscdb`, beside every other editor setting,
/// which stay as they are. The tokens there are encrypted with this Mac's
/// "Cursor Safe Storage" key, the same for every account. The app is quit
/// while swapping, and signing in happens in the app.
fn grok_build(ctx: &Ctx) -> Provider {
    let db = ctx
        .home
        .join("Library/Application Support/Cursor/User/globalStorage/state.vscdb");
    Provider {
        id: "grok-build".into(),
        name: "Grok Build".into(),
        binary: None,
        login: None,
        install: None,
        app: Some(AppInfo {
            bundle_id: "com.todesktop.230313mzl4w4u92".into(),
            name: "Grok Build".into(),
            paths: vec![
                PathBuf::from("/Applications/Grok Build.app"),
                ctx.home.join("Applications").join("Grok Build.app"),
            ],
        }),
        shared_cli: None,
        artifacts: vec![
            // Signed in means a refresh token: a few other `cursorAuth/`
            // rows (the server address, say) can stay after signing out.
            Artifact::sqlite_prefixed_rows(
                "refresh-token",
                db.clone(),
                "ItemTable",
                "key",
                "cursorAuth/refreshToken",
                true,
            ),
            Artifact::sqlite_prefixed_rows("cursor-auth", db.clone(), "ItemTable", "key", "cursorAuth/", false),
        ],
        identity: vec![IdentitySource::SqliteText {
            path: db.clone(),
            sql: GROK_BUILD_IDENTITY_SQL.into(),
        }],
        label: vec![IdentitySource::SqliteText {
            path: db,
            sql: "SELECT CAST(value AS TEXT) FROM ItemTable WHERE key = 'cursorAuth/cachedEmail'".into(),
        }],
        usage: Some(UsageApi::GrokBuildPlan {
            artifact: "cursor-auth".into(),
        }),
        service: None,
        builtin: true,
    }
}

/// xAI Grok CLI: `$GROK_HOME/auth.json`.
fn grok(ctx: &Ctx) -> Provider {
    let home = ctx.dir_from("GROK_HOME", ctx.home.join(".grok"));
    let auth = home.join("auth.json");
    Provider {
        id: "grok".into(),
        name: "Grok CLI".into(),
        binary: Some("grok".into()),
        login: command(&["grok", "login"]),
        install: Some("curl -fsSL https://x.ai/cli/install.sh | bash".into()),
        app: None,
        shared_cli: None,
        artifacts: vec![Artifact::file("auth.json", auth.clone(), true)],
        identity: vec![
            // Current builds key the login by issuer and client:
            // {"https://auth.x.ai::<client>": {"email": …, "key": …}}.
            IdentitySource::JsonAnyChild {
                path: auth.clone(),
                key: "email".into(),
            },
            json_string(&auth, "email"),
            json_string(&auth, "user.email"),
            json_string(&auth, "account.email"),
            jwt(&auth, "id_token", "email"),
            jwt(&auth, "tokens.id_token", "email"),
        ],
        label: Vec::new(),
        usage: Some(UsageApi::Grok {
            artifact: "auth.json".into(),
        }),
        service: None,
        builtin: true,
    }
}

/// OpenCode: one `auth.json` under the XDG data directory holding the
/// credentials of every model provider it is connected to.
/// The account OpenCode 2.x is signed in to: its OpenCode Console login,
/// else a signed-in OpenCode account, else the first connected service.
const OPENCODE_IDENTITY_SQL: &str = "SELECT coalesce(
    (SELECT json_extract(value, '$.metadata.email') FROM credential
      WHERE integration_id = 'opencode' AND json_extract(value, '$.metadata.email') IS NOT NULL
      ORDER BY active DESC, time_updated DESC LIMIT 1),
    (SELECT a.email FROM account a JOIN account_state s ON s.active_account_id = a.id LIMIT 1),
    (SELECT email FROM control_account WHERE active = 1 LIMIT 1),
    (SELECT integration_id || ' · ' || label FROM credential ORDER BY active DESC, time_created LIMIT 1))";

/// The CLIs the OpenCode desktop app keeps for itself, newest first.
fn opencode_app_clis(ctx: &Ctx) -> Vec<PathBuf> {
    let dir = ctx.home.join("Library/Application Support/ai.opencode.desktop/cli");
    let mut found: Vec<PathBuf> = fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path().join("opencode-cli"))
        .filter(|path| path.is_file())
        .collect();
    found.sort();
    found.reverse();
    found
}

/// OpenCode. 2.x keeps its logins in tables of `opencode.db` beside
/// sessions and projects, and runs a background server that holds them;
/// 1.x kept them in `auth.json`. Only the login tables are swapped.
fn opencode(ctx: &Ctx) -> Provider {
    let data = ctx.dir_from("XDG_DATA_HOME", ctx.home.join(".local").join("share"));
    let state = ctx.dir_from("XDG_STATE_HOME", ctx.home.join(".local").join("state"));
    let db = data.join("opencode").join("opencode.db");
    Provider {
        id: "opencode".into(),
        name: "OpenCode".into(),
        binary: Some("opencode".into()),
        login: command(&["opencode", "auth", "login"]),
        install: Some("npm install -g opencode-ai".into()),
        // The desktop app runs the same background service on the same
        // database, so it shares this login; it is closed while swapping.
        app: Some(AppInfo {
            bundle_id: "ai.opencode.desktop".into(),
            name: "OpenCode".into(),
            paths: vec![
                PathBuf::from("/Applications/OpenCode.app"),
                ctx.home.join("Applications").join("OpenCode.app"),
            ],
        }),
        shared_cli: None,
        artifacts: vec![
            Artifact::sqlite_rows(
                "db-login",
                db.clone(),
                &["account", "control_account", "credential", "account_state"],
                true,
            ),
            Artifact::file("auth.json", data.join("opencode").join("auth.json"), true),
        ],
        identity: vec![IdentitySource::SqliteText {
            path: db,
            sql: OPENCODE_IDENTITY_SQL.into(),
        }],
        label: Vec::new(),
        usage: Some(UsageApi::OpenCode {
            artifact: "db-login".into(),
        }),
        service: Some(ServiceInfo {
            name: "the OpenCode background service".into(),
            registration: state.join("opencode").join("service.json"),
            stop: vec!["opencode".into(), "service".into(), "stop".into()],
            start: vec!["opencode".into(), "service".into(), "start".into()],
            fallbacks: opencode_app_clis(ctx),
        }),
        builtin: true,
    }
}

pub fn builtins(ctx: &Ctx) -> Vec<Provider> {
    vec![
        claude(ctx),
        claude_desktop(ctx),
        codex(ctx),
        antigravity(ctx),
        grok(ctx),
        grok_bot(ctx),
        grok_build(ctx),
        opencode(ctx),
    ]
}

// ---- user-defined providers -------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CustomFile {
    #[serde(default)]
    provider: Vec<CustomProvider>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CustomProvider {
    id: String,
    name: Option<String>,
    binary: Option<String>,
    login: Option<Vec<String>>,
    install: Option<String>,
    app: Option<CustomApp>,
    #[serde(default)]
    artifact: Vec<CustomArtifact>,
    #[serde(default)]
    identity: Vec<CustomIdentity>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CustomApp {
    bundle_id: String,
    name: Option<String>,
    #[serde(default)]
    paths: Vec<String>,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
enum CustomArtifact {
    File {
        path: String,
        id: Option<String>,
        #[serde(default = "yes")]
        primary: bool,
    },
    JsonKeys {
        path: String,
        keys: Vec<String>,
        id: Option<String>,
        #[serde(default)]
        primary: bool,
    },
    Dir {
        path: String,
        id: Option<String>,
        #[serde(default)]
        primary: bool,
    },
    Keychain {
        service: String,
        account: Option<String>,
        id: Option<String>,
        #[serde(default = "yes")]
        primary: bool,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CustomIdentity {
    path: String,
    key: String,
    jwt_claim: Option<String>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// Turn free text into something safe as a file name inside a snapshot.
fn slug(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_start_matches('.');
    if trimmed.is_empty() || trimmed == "meta.json" {
        format!("artifact_{trimmed}")
    } else {
        trimmed.to_string()
    }
}

fn build_custom(ctx: &Ctx, raw: CustomProvider) -> Result<Provider> {
    if !valid_id(&raw.id) {
        bail!(
            "provider id '{}' must be 1-32 characters of a-z, 0-9, '-' or '_'",
            raw.id
        );
    }
    if raw.artifact.is_empty() {
        bail!("provider '{}' declares no artifacts", raw.id);
    }
    let mut artifacts: Vec<Artifact> = Vec::new();
    for (index, item) in raw.artifact.into_iter().enumerate() {
        let (explicit, fallback, mut artifact) = match item {
            CustomArtifact::File { path, id, primary } => {
                let path = ctx.expand(&path);
                let fallback = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (id, fallback, Artifact::file("", path, primary))
            }
            CustomArtifact::JsonKeys {
                path,
                keys,
                id,
                primary,
            } => {
                if keys.is_empty() {
                    bail!("provider '{}': a json-keys artifact needs keys", raw.id);
                }
                let path = ctx.expand(&path);
                let fallback = format!(
                    "{}-keys",
                    path.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                );
                let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
                (id, fallback, Artifact::json_keys("", path, &keys, primary))
            }
            CustomArtifact::Dir { path, id, primary } => {
                let path = ctx.expand(&path);
                let fallback = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (id, fallback, Artifact::dir("", path, primary))
            }
            CustomArtifact::Keychain {
                service,
                account,
                id,
                primary,
            } => {
                let account = account.unwrap_or_else(|| ctx.user.clone());
                let fallback = format!("keychain-{service}");
                (
                    id,
                    fallback,
                    Artifact::keychain("", &service, &account, primary),
                )
            }
        };
        let mut id = slug(&explicit.unwrap_or(fallback));
        if artifacts.iter().any(|a| a.id == id) {
            id = format!("{id}-{index}");
        }
        artifact.id = id;
        artifacts.push(artifact);
    }
    if !artifacts.iter().any(|a| a.primary) {
        bail!(
            "provider '{}' needs at least one artifact with primary = true",
            raw.id
        );
    }
    let identity = raw
        .identity
        .into_iter()
        .map(|i| {
            let path = ctx.expand(&i.path);
            match i.jwt_claim {
                Some(claim) => IdentitySource::JwtClaim {
                    path,
                    key: i.key,
                    claim,
                },
                None => IdentitySource::JsonString { path, key: i.key },
            }
        })
        .collect();
    Ok(Provider {
        name: raw.name.unwrap_or_else(|| raw.id.clone()),
        id: raw.id,
        binary: raw.binary,
        login: raw.login.filter(|cmd| !cmd.is_empty()),
        install: raw.install.filter(|cmd| !cmd.trim().is_empty()),
        app: raw.app.map(|app| AppInfo {
            name: app.name.unwrap_or_else(|| app.bundle_id.clone()),
            paths: app.paths.iter().map(|p| ctx.expand(p)).collect(),
            bundle_id: app.bundle_id,
        }),
        shared_cli: None,
        artifacts,
        identity,
        label: Vec::new(),
        usage: None,
        service: None,
        builtin: false,
    })
}

pub fn parse_custom(ctx: &Ctx, text: &str) -> Result<Vec<Provider>> {
    let file: CustomFile = toml::from_str(text)?;
    file.provider
        .into_iter()
        .map(|raw| build_custom(ctx, raw))
        .collect()
}

pub fn custom_file(ctx: &Ctx) -> PathBuf {
    ctx.data_dir.join("providers.toml")
}

/// Built-in providers plus those from `providers.toml`. A custom provider
/// with a built-in's id replaces it.
pub fn load_all(ctx: &Ctx) -> Result<Vec<Provider>> {
    let mut providers = builtins(ctx);
    let path = custom_file(ctx);
    if path.is_file() {
        let text =
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        let custom =
            parse_custom(ctx, &text).with_context(|| format!("parsing {}", path.display()))?;
        for provider in custom {
            match providers.iter_mut().find(|p| p.id == provider.id) {
                Some(slot) => *slot = provider,
                None => providers.push(provider),
            }
        }
    }
    Ok(providers)
}

/// Resolve what the user typed to a provider: exact id, or a unique prefix.
pub fn find<'a>(providers: &'a [Provider], query: &str) -> Result<&'a Provider> {
    let query = query.to_ascii_lowercase();
    if let Some(exact) = providers.iter().find(|p| p.id == query) {
        return Ok(exact);
    }
    let matches: Vec<&Provider> = providers
        .iter()
        .filter(|p| p.id.starts_with(&query))
        .collect();
    let ids = |list: &[&Provider]| {
        list.iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    match matches.as_slice() {
        [only] => Ok(*only),
        [] => bail!(
            "unknown provider '{query}' (available: {})",
            ids(&providers.iter().collect::<Vec<_>>())
        ),
        many => bail!("'{query}' is ambiguous: {}", ids(many)),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_an_email_among_other_bytes() {
        assert_eq!(find_email(b"\x01{\"email\":\"me.x+1@mail.example.com\"}").as_deref(), Some("me.x+1@mail.example.com"));
        assert_eq!(find_email(b"@@ not@this but@here.io").as_deref(), Some("but@here.io"));
        assert_eq!(find_email(b"no address @ all"), None);
    }

    use super::*;
    use crate::artifact::Kind;

    #[test]
    fn builtins_follow_env_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = Ctx::for_test(dir.path(), false);
        ctx.set_var("CODEX_HOME", "/tmp/codex-alt");
        ctx.set_var("XDG_DATA_HOME", "/tmp/xdg");
        let providers = builtins(&ctx);
        let path_of = |id: &str| {
            let p = find(&providers, id).unwrap();
            match &p.artifacts[0].kind {
                Kind::File { path } | Kind::SqliteRows { path, .. } => path.clone(),
                other => panic!("unexpected {other:?}"),
            }
        };
        assert_eq!(path_of("codex"), PathBuf::from("/tmp/codex-alt/auth.json"));
        assert_eq!(
            path_of("opencode"),
            PathBuf::from("/tmp/xdg/opencode/opencode.db")
        );
        assert_eq!(path_of("grok"), dir.path().join(".grok/auth.json"));
        assert_eq!(
            path_of("claude"),
            dir.path().join(".claude/.credentials.json")
        );
    }

    #[test]
    fn claude_uses_keychain_when_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx::for_test(dir.path(), true);
        let providers = builtins(&ctx);
        let claude = find(&providers, "claude").unwrap();
        assert!(matches!(
            &claude.artifacts[0].kind,
            Kind::Keychain { service, account }
                if service == "Claude Code-credentials" && account == "tester"
        ));
    }

    #[test]
    fn reads_the_email_cached_next_to_an_account_id() {
        let dir = tempfile::tempdir().unwrap();
        let idb = dir.path().join("https_claude.ai_0.indexeddb.leveldb");
        fs::create_dir_all(&idb).unwrap();
        let id = "09f01da4-8573-4be3-9c4f-42b5cf8c50da";
        let other = "11111111-2222-4333-8444-555555555555";
        let record = |uuid: &str, email: &str| {
            let mut b = b"\x00\xffo\"\x04uuid\"".to_vec();
            b.push(uuid.len() as u8);
            b.extend_from_slice(uuid.as_bytes());
            b.extend_from_slice(b"\"\x0demail_address\"");
            b.push(email.len() as u8);
            b.extend_from_slice(email.as_bytes());
            b.extend_from_slice(b"\"\x09full_name\"\x04Phil");
            b
        };
        let mut log = b"noise".to_vec();
        log.extend(record(other, "someone@else.io"));
        log.extend(record(id, "me@example.com"));
        fs::write(idb.join("000004.log"), &log).unwrap();
        fs::write(idb.join("000005.ldb"), b"\x8f\x01compressed garbage").unwrap();

        assert_eq!(cached_email(dir.path(), id).as_deref(), Some("me@example.com"));
        assert_eq!(cached_email(dir.path(), other).as_deref(), Some("someone@else.io"));
        assert_eq!(cached_email(dir.path(), "not-there"), None);
        assert_eq!(cached_email(dir.path(), ""), None);
        assert_eq!(cached_email(&dir.path().join("missing"), id), None);

        // A record cut off in the middle yields nothing rather than garbage.
        let mut cut = record(id, "me@example.com");
        cut.truncate(cut.len() - 25);
        fs::write(idb.join("000004.log"), &cut).unwrap();
        assert_eq!(cached_email(dir.path(), id), None);

        // Blink compressed the value with Snappy ("mail" of "gmail" became a
        // copy of the "mail" in "email_address"), and the LevelDB log split
        // it across a block boundary.
        let mut value = vec![b'x'; 40_000];
        value.extend(record(id, "someone@gmail.com"));
        let mail = find_bytes_in(&value, b"email_address") + 1;
        let gmail = find_bytes_in(&value, b"gmail.com") + 1;
        let packed = crate::chromium::tests::snappy_encode(&value, &[(gmail, 4, gmail - mail)]);
        let mut stored = b"\xff\x11\x02".to_vec();
        stored.extend(packed);
        assert!(find_bytes_in_opt(&stored, b"gmail").is_none(), "not readable as-is");
        let log = crate::chromium::tests::leveldb_log(&[b"other record", &stored]);
        fs::write(idb.join("000004.log"), &log).unwrap();
        assert_eq!(cached_email(dir.path(), id).as_deref(), Some("someone@gmail.com"));

        // After compaction the same value sits in a Snappy-compressed table.
        fs::remove_file(idb.join("000004.log")).unwrap();
        fs::write(idb.join("000007.ldb"), crate::chromium::tests::leveldb_table(&stored, true)).unwrap();
        assert_eq!(cached_email(dir.path(), id).as_deref(), Some("someone@gmail.com"));
    }

    fn find_bytes_in_opt(hay: &[u8], needle: &[u8]) -> Option<usize> {
        crate::chromium::find_bytes(hay, needle)
    }

    fn find_bytes_in(hay: &[u8], needle: &[u8]) -> usize {
        find_bytes_in_opt(hay, needle).expect("present")
    }

    #[test]
    fn find_accepts_unique_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx::for_test(dir.path(), false);
        let providers = builtins(&ctx);
        assert_eq!(find(&providers, "claude").unwrap().id, "claude", "exact id wins over prefix");
        assert_eq!(find(&providers, "claude-d").unwrap().id, "claude-desktop");
        assert!(find(&providers, "cl").is_err(), "claude and claude-desktop both match");
        assert_eq!(find(&providers, "Codex").unwrap().id, "codex");
        assert!(find(&providers, "g").is_err(), "grok and grok-bot both match");
        assert!(find(&providers, "nope").is_err());
    }

    #[test]
    fn parses_custom_providers() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx::for_test(dir.path(), false);
        let text = r#"
            [[provider]]
            id = "qwen"
            name = "Qwen Code"
            binary = "qwen"
            login = ["qwen"]

            [[provider.artifact]]
            type = "file"
            path = "~/.qwen/oauth_creds.json"

            [[provider.artifact]]
            type = "json-keys"
            path = "~/.qwen/settings.json"
            keys = ["security.auth"]

            [[provider.identity]]
            path = "~/.qwen/oauth_creds.json"
            key = "id_token"
            jwt_claim = "email"
        "#;
        let providers = parse_custom(&ctx, text).unwrap();
        assert_eq!(providers.len(), 1);
        let qwen = &providers[0];
        assert_eq!(qwen.name, "Qwen Code");
        assert_eq!(qwen.artifacts.len(), 2);
        assert_eq!(qwen.artifacts[0].id, "oauth_creds.json");
        assert!(qwen.artifacts[0].primary);
        assert_eq!(qwen.artifacts[1].id, "settings.json-keys");
        assert!(!qwen.artifacts[1].primary);
        assert!(matches!(
            &qwen.artifacts[0].kind,
            Kind::File { path } if *path == dir.path().join(".qwen/oauth_creds.json")
        ));
    }

    #[test]
    fn rejects_bad_custom_providers() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx::for_test(dir.path(), false);
        assert!(parse_custom(&ctx, "[[provider]]\nid = \"Bad Id\"").is_err());
        assert!(parse_custom(&ctx, "[[provider]]\nid = \"empty\"").is_err());
        let no_primary = r#"
            [[provider]]
            id = "x"
            [[provider.artifact]]
            type = "json-keys"
            path = "~/x.json"
            keys = ["a"]
        "#;
        assert!(parse_custom(&ctx, no_primary).is_err());
    }

    #[test]
    fn custom_provider_overrides_builtin() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx::for_test(dir.path(), false);
        fs::create_dir_all(&ctx.data_dir).unwrap();
        fs::write(
            custom_file(&ctx),
            "[[provider]]\nid = \"grok\"\n[[provider.artifact]]\ntype = \"file\"\npath = \"~/.grok-cli/auth.json\"\n",
        )
        .unwrap();
        let providers = load_all(&ctx).unwrap();
        assert_eq!(providers.len(), builtins(&ctx).len(), "replaced, not added");
        let grok = find(&providers, "grok").unwrap();
        assert!(!grok.builtin);
        assert!(matches!(
            &grok.artifacts[0].kind,
            Kind::File { path } if *path == dir.path().join(".grok-cli/auth.json")
        ));
    }
}
