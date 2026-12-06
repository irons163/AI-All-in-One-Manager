//! End-to-end account flows against a throwaway home directory. Nothing here
//! touches the real home or the real keychain.

use aiom::ctx::Ctx;
use aiom::ops;
use aiom::provider::{self, Provider};
use aiom::store;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

fn setup(keychain: bool) -> (TempDir, Ctx) {
    let dir = tempfile::tempdir().unwrap();
    let ctx = Ctx::for_test(dir.path(), keychain);
    (dir, ctx)
}

fn get(ctx: &Ctx, id: &str) -> Provider {
    let all = provider::load_all(ctx).unwrap();
    provider::find(&all, id).unwrap().clone()
}

/// Put a stand-in `<name>.app` in the test home's ~/Applications, so steps
/// that need the desktop app installed do not depend on the machine.
fn install_app(home: &Path, name: &str) {
    fs::create_dir_all(home.join("Applications").join(format!("{name}.app"))).unwrap();
}

fn write(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_string_pretty(value).unwrap()).unwrap();
}

fn read(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn codex_auth(home: &Path) -> PathBuf {
    home.join(".codex/auth.json")
}

fn codex_login(home: &Path, email: &str, token: &str) {
    write(
        &codex_auth(home),
        &json!({"email": email, "tokens": {"access_token": token}}),
    );
}

#[test]
fn save_and_switch_between_two_accounts() {
    let (dir, ctx) = setup(false);
    let codex = get(&ctx, "codex");

    assert!(ops::save(&ctx, &codex, "work", false, None).is_err(), "not logged in yet");

    codex_login(dir.path(), "work@corp.com", "w1");
    let meta = ops::save(&ctx, &codex, "work", false, Some("day job".into())).unwrap();
    assert_eq!(meta.identity.as_deref(), Some("work@corp.com"));
    assert!(ops::save(&ctx, &codex, "work", false, None).is_err(), "needs --force");

    codex_login(dir.path(), "me@home.io", "p1");
    ops::save(&ctx, &codex, "personal", false, None).unwrap();
    assert_eq!(store::active(&ctx, "codex").unwrap().as_deref(), Some("personal"));

    let report = ops::switch(&ctx, &codex, "work", false).unwrap();
    assert!(report.synced);
    assert!(report.warnings.is_empty());
    assert_eq!(read(&codex_auth(dir.path()))["email"], "work@corp.com");
    assert_eq!(store::active(&ctx, "codex").unwrap().as_deref(), Some("work"));

    ops::switch(&ctx, &codex, "personal", false).unwrap();
    assert_eq!(read(&codex_auth(dir.path()))["email"], "me@home.io");

    assert!(ops::switch(&ctx, &codex, "nobody", false).is_err());
    assert_eq!(store::list(&ctx, "codex").unwrap().len(), 2);
}

#[test]
fn refreshed_tokens_follow_the_account() {
    let (dir, ctx) = setup(false);
    let codex = get(&ctx, "codex");
    codex_login(dir.path(), "a@x.io", "a1");
    ops::save(&ctx, &codex, "a", false, None).unwrap();
    codex_login(dir.path(), "b@x.io", "b1");
    ops::save(&ctx, &codex, "b", false, None).unwrap();

    ops::switch(&ctx, &codex, "a", false).unwrap();
    // The CLI refreshes a's token in place while a is active.
    codex_login(dir.path(), "a@x.io", "a2-refreshed");

    ops::switch(&ctx, &codex, "b", false).unwrap();
    assert_eq!(read(&codex_auth(dir.path()))["tokens"]["access_token"], "b1");
    ops::switch(&ctx, &codex, "a", false).unwrap();
    assert_eq!(
        read(&codex_auth(dir.path()))["tokens"]["access_token"],
        "a2-refreshed"
    );
}

#[test]
fn switching_to_the_active_account_is_a_no_op() {
    let (dir, ctx) = setup(false);
    let codex = get(&ctx, "codex");
    codex_login(dir.path(), "a@x.io", "a1");
    ops::save(&ctx, &codex, "a", false, None).unwrap();
    codex_login(dir.path(), "a@x.io", "a2-refreshed");

    let report = ops::switch(&ctx, &codex, "a", false).unwrap();
    assert!(report.already_active);
    assert_eq!(
        read(&codex_auth(dir.path()))["tokens"]["access_token"],
        "a2-refreshed",
        "a fresher live token is not rolled back"
    );

    let report = ops::switch(&ctx, &codex, "a", true).unwrap();
    assert!(!report.already_active);
    assert_eq!(read(&codex_auth(dir.path()))["tokens"]["access_token"], "a1");
}

#[test]
fn a_foreign_live_login_never_overwrites_an_account() {
    let (dir, ctx) = setup(false);
    let codex = get(&ctx, "codex");
    codex_login(dir.path(), "a@x.io", "a1");
    ops::save(&ctx, &codex, "a", false, None).unwrap();
    codex_login(dir.path(), "b@x.io", "b1");
    ops::save(&ctx, &codex, "b", false, None).unwrap();
    ops::switch(&ctx, &codex, "a", false).unwrap();

    // The user logs in as someone else directly in the CLI.
    codex_login(dir.path(), "stranger@x.io", "s1");
    assert!(ops::sync(&ctx, &codex, false).is_err());

    let report = ops::switch(&ctx, &codex, "b", false).unwrap();
    assert!(!report.synced);
    assert_eq!(report.warnings.len(), 1);
    assert_eq!(read(&codex_auth(dir.path()))["email"], "b@x.io");

    // The stranger's login was backed up, and 'a' is still a.
    let backup = report.backup.unwrap();
    assert_eq!(read(&backup.join("auth.json"))["email"], "stranger@x.io");
    ops::switch(&ctx, &codex, "a", false).unwrap();
    assert_eq!(read(&codex_auth(dir.path()))["email"], "a@x.io");

    // `restore` brings back what was live before that last switch (b).
    let (_, identity) = ops::restore(&ctx, &codex).unwrap();
    assert_eq!(identity.as_deref(), Some("b@x.io"));
    assert_eq!(read(&codex_auth(dir.path()))["email"], "b@x.io");
    assert_eq!(store::active(&ctx, "codex").unwrap(), None);
}

#[test]
fn claude_switch_preserves_the_rest_of_claude_json() {
    let (dir, ctx) = setup(false);
    let claude = get(&ctx, "claude");
    let creds = dir.path().join(".claude/.credentials.json");
    let state = dir.path().join(".claude.json");
    let login = |email: &str, token: &str, startups: u32| {
        write(&creds, &json!({"claudeAiOauth": {"accessToken": token}}));
        write(
            &state,
            &json!({
                "numStartups": startups,
                "oauthAccount": {"emailAddress": email, "organizationName": "Org"},
                "projects": {"/tmp/p": {"history": []}}
            }),
        );
    };

    login("a@x.io", "tok-a", 1);
    ops::save(&ctx, &claude, "a", false, None).unwrap();
    login("b@x.io", "tok-b", 2);
    ops::save(&ctx, &claude, "b", false, None).unwrap();

    ops::switch(&ctx, &claude, "a", false).unwrap();
    assert_eq!(read(&creds)["claudeAiOauth"]["accessToken"], "tok-a");
    let root = read(&state);
    assert_eq!(root["oauthAccount"]["emailAddress"], "a@x.io");
    assert_eq!(root["numStartups"], 2, "unrelated state is not rolled back");
    assert!(root["projects"]["/tmp/p"].is_object());
    let keys: Vec<&String> = root.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["numStartups", "oauthAccount", "projects"]);
}

#[test]
fn claude_keychain_credentials_are_swapped() {
    let (dir, ctx) = setup(true);
    let claude = get(&ctx, "claude");
    let state = dir.path().join(".claude.json");
    let service = "Claude Code-credentials";
    let login = |email: &str, token: &str| {
        ctx.secrets.set(service, "tester", token).unwrap();
        write(&state, &json!({"oauthAccount": {"emailAddress": email}}));
    };

    login("a@x.io", "kc-a");
    ops::save(&ctx, &claude, "a", false, None).unwrap();
    login("b@x.io", "kc-b");
    ops::save(&ctx, &claude, "b", false, None).unwrap();

    ops::switch(&ctx, &claude, "a", false).unwrap();
    assert_eq!(ctx.secrets.get(service, "tester").unwrap().as_deref(), Some("kc-a"));
    assert_eq!(read(&state)["oauthAccount"]["emailAddress"], "a@x.io");

    // Saved copies live in the keychain, not on disk.
    let on_disk = store::profile_loc(&ctx, "claude", "b").dir.join("keychain-credentials");
    assert!(!on_disk.exists());
    assert_eq!(
        ctx.secrets.get("aiom:claude:b", "keychain-credentials").unwrap().as_deref(),
        Some("kc-b")
    );

    ops::rename(&ctx, &claude, "b", "second").unwrap();
    assert_eq!(ctx.secrets.get("aiom:claude:b", "keychain-credentials").unwrap(), None);
    ops::switch(&ctx, &claude, "second", false).unwrap();
    assert_eq!(ctx.secrets.get(service, "tester").unwrap().as_deref(), Some("kc-b"));

    ops::remove(&ctx, &claude, "a").unwrap();
    assert_eq!(ctx.secrets.get("aiom:claude:a", "keychain-credentials").unwrap(), None);
    assert_eq!(store::list(&ctx, "claude").unwrap().len(), 1);
}

#[test]
fn artifacts_absent_from_an_account_are_removed_on_switch() {
    let (dir, ctx) = setup(false);
    let tool = provider::parse_custom(
        &ctx,
        r#"
        [[provider]]
        id = "tool"
        artifact = [
            { type = "file", path = "~/.tool/oauth_creds.json" },
            { type = "file", path = "~/.tool/accounts.json", primary = false },
            { type = "file", path = "~/.tool/.env" },
            { type = "json-keys", path = "~/.tool/settings.json", keys = ["security.auth"] },
        ]
        identity = [{ path = "~/.tool/accounts.json", key = "active" }]
        "#,
    )
    .unwrap()
    .remove(0);
    let g = dir.path().join(".tool");

    // Account 1: Google login.
    write(&g.join("oauth_creds.json"), &json!({"refresh_token": "r1"}));
    write(&g.join("accounts.json"), &json!({"active": "g@x.io", "old": []}));
    write(
        &g.join("settings.json"),
        &json!({"ui": {"theme": "dark"}, "security": {"auth": {"selectedType": "oauth-personal"}}}),
    );
    ops::save(&ctx, &tool, "google", false, None).unwrap();

    // Account 2: API key only.
    fs::remove_file(g.join("oauth_creds.json")).unwrap();
    fs::remove_file(g.join("accounts.json")).unwrap();
    fs::write(g.join(".env"), "TOOL_API_KEY=k\n").unwrap();
    write(
        &g.join("settings.json"),
        &json!({"ui": {"theme": "dark"}, "security": {"auth": {"selectedType": "api-key"}}}),
    );
    ops::save(&ctx, &tool, "apikey", false, None).unwrap();

    ops::switch(&ctx, &tool, "google", false).unwrap();
    assert!(g.join("oauth_creds.json").is_file());
    assert!(!g.join(".env").exists(), "the API key belongs to the other account");
    let settings = read(&g.join("settings.json"));
    assert_eq!(settings["security"]["auth"]["selectedType"], "oauth-personal");
    assert_eq!(settings["ui"]["theme"], "dark");

    ops::switch(&ctx, &tool, "apikey", false).unwrap();
    assert!(!g.join("oauth_creds.json").exists());
    assert_eq!(fs::read_to_string(g.join(".env")).unwrap(), "TOOL_API_KEY=k\n");
}

#[test]
fn next_cycles_and_remove_clears_active() {
    let (dir, ctx) = setup(false);
    let grok = get(&ctx, "grok");
    let auth = dir.path().join(".grok/auth.json");
    for name in ["one", "three", "two"] {
        write(&auth, &json!({"email": format!("{name}@x.io")}));
        ops::save(&ctx, &grok, name, false, None).unwrap();
    }
    // Sorted: one, three, two. Active is "two", the last saved.
    assert_eq!(ops::next_account(&ctx, &grok).unwrap(), "one");
    ops::switch(&ctx, &grok, "one", false).unwrap();
    assert_eq!(ops::next_account(&ctx, &grok).unwrap(), "three");

    ops::remove(&ctx, &grok, "one").unwrap();
    assert_eq!(store::active(&ctx, "grok").unwrap(), None);
    assert!(auth.is_file(), "removing an account leaves the live login alone");
    assert!(ops::remove(&ctx, &grok, "one").is_err());

    let st = ops::status(&ctx, &grok).unwrap();
    assert!(st.logged_in);
    assert_eq!(st.live_identity.as_deref(), Some("one@x.io"));
    assert!(st.active.is_none());
    assert_eq!(st.accounts.len(), 2);
}

#[test]
fn opencode_accounts_work_without_an_identity() {
    let (dir, ctx) = setup(false);
    let opencode = get(&ctx, "opencode");
    let auth = dir.path().join(".local/share/opencode/auth.json");
    write(&auth, &json!({"anthropic": {"type": "oauth", "refresh": "r1"}}));
    ops::save(&ctx, &opencode, "max", false, None).unwrap();
    write(&auth, &json!({"openai": {"type": "api", "key": "k"}}));
    ops::save(&ctx, &opencode, "api", false, None).unwrap();

    ops::switch(&ctx, &opencode, "max", false).unwrap();
    assert!(read(&auth)["anthropic"].is_object());
    ops::switch(&ctx, &opencode, "api", false).unwrap();
    assert!(read(&auth)["openai"].is_object());
}

#[test]
fn adopt_saves_an_unsaved_login_under_its_identity() {
    let (dir, ctx) = setup(false);
    let codex = get(&ctx, "codex");
    assert!(ops::adopt(&ctx, &codex).unwrap().is_none(), "not logged in");

    codex_login(dir.path(), "phil@home.io", "p1");
    let adopted = ops::adopt(&ctx, &codex).unwrap().expect("saved");
    assert!(adopted.created);
    assert_eq!(adopted.name, "phil");
    assert_eq!(adopted.identity.as_deref(), Some("phil@home.io"));
    assert_eq!(store::active(&ctx, "codex").unwrap().as_deref(), Some("phil"));

    // Nothing more to do, even after the CLI refreshes the token.
    codex_login(dir.path(), "phil@home.io", "p2");
    assert!(ops::adopt(&ctx, &codex).unwrap().is_none());
    assert_eq!(store::list(&ctx, "codex").unwrap().len(), 1);
}

#[test]
fn adopt_follows_logins_made_outside_aiom() {
    let (dir, ctx) = setup(false);
    let codex = get(&ctx, "codex");
    codex_login(dir.path(), "phil@home.io", "p1");
    ops::adopt(&ctx, &codex).unwrap();

    // The user runs `codex login` as someone else: a second account appears.
    codex_login(dir.path(), "phil@work.io", "w1");
    let second = ops::adopt(&ctx, &codex).unwrap().expect("saved");
    assert!(second.created);
    assert_eq!(second.name, "phil@work.io", "the short name was taken");
    assert_eq!(store::active(&ctx, "codex").unwrap().as_deref(), Some("phil@work.io"));

    // Logging back in as the first user reattaches the existing account
    // and keeps the fresher token, without creating a duplicate.
    codex_login(dir.path(), "PHIL@home.io", "p3");
    let back = ops::adopt(&ctx, &codex).unwrap().expect("reattached");
    assert!(!back.created);
    assert_eq!(back.name, "phil");
    assert_eq!(store::list(&ctx, "codex").unwrap().len(), 2);

    ops::switch(&ctx, &codex, "phil@work.io", false).unwrap();
    assert_eq!(read(&codex_auth(dir.path()))["tokens"]["access_token"], "w1");
    ops::switch(&ctx, &codex, "phil", false).unwrap();
    assert_eq!(read(&codex_auth(dir.path()))["tokens"]["access_token"], "p3");
}

#[test]
fn adopt_recognises_identity_less_logins_by_content() {
    let (dir, ctx) = setup(false);
    let opencode = get(&ctx, "opencode");
    let auth = dir.path().join(".local/share/opencode/auth.json");

    write(&auth, &json!({"anthropic": {"refresh": "r1"}}));
    let first = ops::adopt(&ctx, &opencode).unwrap().expect("saved");
    assert_eq!(first.name, "account");

    write(&auth, &json!({"openai": {"key": "k"}}));
    ops::save(&ctx, &opencode, "api", false, None).unwrap();
    ops::switch(&ctx, &opencode, "account", false).unwrap();

    // After a restore there is no active account; the live login is byte for
    // byte the saved "api" account, so it is reattached rather than duplicated.
    ops::restore(&ctx, &opencode).unwrap();
    let again = ops::adopt(&ctx, &opencode).unwrap().expect("reattached");
    assert!(!again.created);
    assert_eq!(again.name, "api");

    // A login that matches nothing gets a new numbered name.
    ops::restore(&ctx, &opencode).unwrap();
    write(&auth, &json!({"xai": {"key": "new"}}));
    let third = ops::adopt(&ctx, &opencode).unwrap().expect("saved");
    assert!(third.created);
    assert_eq!(third.name, "account-2");
    assert_eq!(store::list(&ctx, "opencode").unwrap().len(), 3);
}

// ---- Claude desktop app ------------------------------------------------------

use aiom::apps::FakeApps;

const BUNDLE: &str = "com.anthropic.claudefordesktop";

fn desktop_dir(home: &Path) -> PathBuf {
    home.join("Library/Application Support/Claude")
}

/// Lay out a signed-in Claude desktop profile for account `who`.
fn desktop_login(home: &Path, who: &str, startups: u32) {
    let dir = desktop_dir(home);
    write(
        &dir.join("config.json"),
        &json!({
            "locale": "zh-TW",
            "launches": startups,
            "lastKnownAccountUuid": format!("uuid-{who}"),
            "oauth:tokenCacheV2": format!("djEw-v2-{who}"),
            "oauth:tokenCache": format!("djEw-v1-{who}"),
            "userThemeMode": "dark"
        }),
    );
    fs::write(dir.join("Cookies"), format!("sqlite cookies of {who}")).unwrap();
    let ls = dir.join("Local Storage/leveldb");
    let _ = fs::remove_dir_all(dir.join("Local Storage"));
    fs::create_dir_all(&ls).unwrap();
    fs::write(ls.join("000003.log"), format!("local storage of {who}")).unwrap();
    let idb = dir.join("IndexedDB/https_claude.ai_0.indexeddb.leveldb");
    let _ = fs::remove_dir_all(dir.join("IndexedDB"));
    fs::create_dir_all(&idb).unwrap();
    fs::write(idb.join("CURRENT"), format!("idb of {who}")).unwrap();
    // The web app's cached account object, V8-serialised as the app stores it.
    fs::write(idb.join("000004.log"), v8_account(&format!("uuid-{who}"), &format!("{who}@example.com"))).unwrap();
    // Not part of the login: must never be touched.
    fs::create_dir_all(dir.join("claude-code-sessions")).unwrap();
    fs::write(dir.join("claude_desktop_config.json"), "{\"mcpServers\":{}}").unwrap();
}

fn v8_account(uuid: &str, email: &str) -> Vec<u8> {
    let mut b = b"\xff\x0fo\"\x04uuid\"".to_vec();
    b.push(uuid.len() as u8);
    b.extend_from_slice(uuid.as_bytes());
    b.extend_from_slice(b"\"\x0demail_address\"");
    b.push(email.len() as u8);
    b.extend_from_slice(email.as_bytes());
    b
}

fn desktop_ctx(home: &Path, running: bool, refuse_quit: bool) -> Ctx {
    let mut ctx = Ctx::for_test(home, false);
    let apps = FakeApps::default();
    apps.running.set(running);
    apps.refuse_quit.set(refuse_quit);
    ctx.apps = Box::new(apps);
    ctx
}

fn who_is_live(home: &Path) -> String {
    let dir = desktop_dir(home);
    let config = read(&dir.join("config.json"));
    let cookies = fs::read_to_string(dir.join("Cookies")).unwrap();
    let ls = fs::read_to_string(dir.join("Local Storage/leveldb/000003.log")).unwrap();
    let idb = fs::read_to_string(dir.join("IndexedDB/https_claude.ai_0.indexeddb.leveldb/CURRENT")).unwrap();
    let who = config["lastKnownAccountUuid"].as_str().unwrap().trim_start_matches("uuid-").to_string();
    assert_eq!(config["oauth:tokenCacheV2"], format!("djEw-v2-{who}"));
    assert_eq!(cookies, format!("sqlite cookies of {who}"));
    assert_eq!(ls, format!("local storage of {who}"));
    assert_eq!(idb, format!("idb of {who}"));
    who
}

#[test]
fn desktop_switch_closes_swaps_and_reopens_the_app() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let ctx = desktop_ctx(home, true, false);
    let desktop = get(&ctx, "claude-desktop");

    desktop_login(home, "alice", 1);
    let a = ops::adopt(&ctx, &desktop).unwrap().unwrap();
    assert_eq!(a.name, "alice", "named after the cached email");
    assert_eq!(a.identity.as_deref(), Some("uuid-alice"), "matched by the account id");
    assert_eq!(a.label.as_deref(), Some("alice@example.com"));

    desktop_login(home, "bob", 2);
    let bob = ops::save(&ctx, &desktop, "bob", false, None).unwrap();
    assert_eq!(bob.label.as_deref(), Some("bob@example.com"));
    assert!(ctx.apps.log().is_empty(), "saving never closes the app");

    // The app keeps working on bob and writes unrelated settings meanwhile.
    let mut config = read(&desktop_dir(home).join("config.json"));
    config["userThemeMode"] = json!("light");
    write(&desktop_dir(home).join("config.json"), &config);

    let report = ops::switch(&ctx, &desktop, "alice", false).unwrap();
    assert_eq!(report.label.as_deref(), Some("alice@example.com"));
    assert_eq!(ctx.apps.log(), [format!("quit {BUNDLE}"), format!("launch {BUNDLE}")]);
    assert_eq!(report.restarted_app.as_deref(), Some("Claude"));
    assert!(report.synced);
    assert_eq!(who_is_live(home), "alice");
    let config = read(&desktop_dir(home).join("config.json"));
    assert_eq!(config["userThemeMode"], "light", "settings outside the login stay as they are");
    assert_eq!(config["launches"], 2);
    assert!(desktop_dir(home).join("claude-code-sessions").is_dir());
    assert_eq!(
        fs::read_to_string(desktop_dir(home).join("claude_desktop_config.json")).unwrap(),
        "{\"mcpServers\":{}}"
    );

    ops::switch(&ctx, &desktop, "bob", false).unwrap();
    assert_eq!(who_is_live(home), "bob");

    // Already on bob: nothing is closed.
    let before = ctx.apps.log().len();
    assert!(ops::switch(&ctx, &desktop, "bob", false).unwrap().already_active);
    assert_eq!(ctx.apps.log().len(), before);
}

#[test]
fn desktop_switch_changes_nothing_when_the_app_will_not_quit() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let ctx = desktop_ctx(home, false, false);
    let desktop = get(&ctx, "claude-desktop");
    desktop_login(home, "alice", 1);
    ops::save(&ctx, &desktop, "alice", false, None).unwrap();
    desktop_login(home, "bob", 1);
    ops::save(&ctx, &desktop, "bob", false, None).unwrap();

    // Not running: switched without starting it.
    ops::switch(&ctx, &desktop, "alice", false).unwrap();
    assert!(ctx.apps.log().is_empty());
    assert_eq!(who_is_live(home), "alice");

    let mut stubborn = desktop_ctx(home, true, true);
    stubborn.set_var("AIOM_QUIT_TIMEOUT_SECS", "1");
    let err = ops::switch(&stubborn, &desktop, "bob", false).unwrap_err();
    assert!(format!("{err:#}").contains("did not quit"), "{err:#}");
    assert!(format!("{err:#}").contains("nothing was changed"), "{err:#}");
    assert_eq!(who_is_live(home), "alice", "the live login is untouched");
    assert_eq!(store::active(&stubborn, "claude-desktop").unwrap().as_deref(), Some("alice"));
    assert_eq!(stubborn.apps.log(), [format!("quit {BUNDLE}")], "not restarted either");
}

#[test]
fn desktop_logout_makes_room_for_a_new_named_account() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    // The app has to be "installed" for a logout to be offered.
    let mut ctx = desktop_ctx(home, true, false);
    fs::create_dir_all(home.join("Applications/Claude.app")).unwrap();
    ctx.set_var("PATH", "/usr/bin");
    let desktop = get(&ctx, "claude-desktop");

    desktop_login(home, "alice", 1);
    ops::save(&ctx, &desktop, "alice", false, None).unwrap();
    assert!(ops::app_logout(&ctx, &desktop, Some("alice")).is_err(), "name taken");

    ops::app_logout(&ctx, &desktop, Some("work")).unwrap();
    assert_eq!(ctx.apps.log(), [format!("quit {BUNDLE}"), format!("launch {BUNDLE}")]);
    let d = desktop_dir(home);
    assert!(!d.join("Cookies").exists());
    assert!(!d.join("Local Storage").exists());
    let config = read(&d.join("config.json"));
    assert!(config.get("oauth:tokenCacheV2").is_none());
    assert_eq!(config["locale"], "zh-TW", "only the login is cleared");
    assert!(!desktop.logged_in(&ctx));
    assert_eq!(store::active(&ctx, "claude-desktop").unwrap(), None);

    // The user signs in to another account inside the app.
    desktop_login(home, "carol", 1);
    let saved = ops::adopt(&ctx, &desktop).unwrap().unwrap();
    assert_eq!(saved.name, "work", "the name chosen beforehand is used");
    assert!(store::load_state(&ctx).unwrap().pending.is_empty());

    ops::switch(&ctx, &desktop, "alice", false).unwrap();
    assert_eq!(who_is_live(home), "alice");
    ops::switch(&ctx, &desktop, "work", false).unwrap();
    assert_eq!(who_is_live(home), "carol");
}

#[test]
fn desktop_email_is_a_label_not_an_identity() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let ctx = desktop_ctx(home, false, false);
    let desktop = get(&ctx, "claude-desktop");
    let idb_log = desktop_dir(home).join("IndexedDB/https_claude.ai_0.indexeddb.leveldb/000004.log");

    // The cache has been compacted away: no readable email.
    desktop_login(home, "dana", 1);
    fs::remove_file(&idb_log).unwrap();
    let first = ops::adopt(&ctx, &desktop).unwrap().unwrap();
    assert_eq!(first.name, "account");
    assert_eq!(first.label, None);

    // Later the app writes the account object again: the existing account
    // learns its email; no second account appears for the same person.
    fs::write(&idb_log, v8_account("uuid-dana", "dana@example.com")).unwrap();
    assert!(ops::adopt(&ctx, &desktop).unwrap().is_none());
    let accounts = store::list(&ctx, "claude-desktop").unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].label.as_deref(), Some("dana@example.com"));
    assert_eq!(accounts[0].shown(), Some("dana@example.com"));

    // And when the email disappears again, it is still the same account.
    fs::remove_file(&idb_log).unwrap();
    assert!(ops::adopt(&ctx, &desktop).unwrap().is_none());
    let st = ops::status(&ctx, &desktop).unwrap();
    assert!(st.matches_active);
    assert_eq!(st.live_label, None);
    assert_eq!(st.active.unwrap().label.as_deref(), Some("dana@example.com"), "the saved label is kept");
}

#[test]
fn desktop_backfills_the_email_of_an_inactive_account_from_its_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let ctx = desktop_ctx(home, false, false);
    let desktop = get(&ctx, "claude-desktop");
    let idb_log = desktop_dir(home).join("IndexedDB/https_claude.ai_0.indexeddb.leveldb/000004.log");

    // "erin" was saved while her email could not be read...
    desktop_login(home, "erin", 1);
    let cached = fs::read(&idb_log).unwrap();
    fs::remove_file(&idb_log).unwrap();
    ops::save(&ctx, &desktop, "erin", false, None).unwrap();
    // ...then the cache appeared and was folded into her snapshot on the
    // way out, but by a version of aiom that did not record labels.
    fs::write(&idb_log, &cached).unwrap();
    ops::sync(&ctx, &desktop, false).unwrap();
    let mut meta = store::load_meta(&ctx, "claude-desktop", "erin").unwrap().unwrap();
    meta.label = None;
    store::save_meta(&ctx, &meta).unwrap();

    desktop_login(home, "frank", 1);
    ops::save(&ctx, &desktop, "frank", false, None).unwrap();

    // erin is not live; her email comes from her saved snapshot.
    let label = ops::backfill_label(&ctx, &desktop, "erin").unwrap();
    assert_eq!(label.as_deref(), Some("erin@example.com"));
    let meta = store::load_meta(&ctx, "claude-desktop", "erin").unwrap().unwrap();
    assert_eq!(meta.label.as_deref(), Some("erin@example.com"));
    assert_eq!(who_is_live(home), "frank", "the live login is not touched");

    // Providers without labels, and accounts that already have one, are left as they are.
    assert_eq!(ops::backfill_label(&ctx, &desktop, "frank").unwrap().as_deref(), Some("frank@example.com"));
    let codex = get(&ctx, "codex");
    assert_eq!(ops::backfill_label(&ctx, &codex, "nobody").unwrap(), None);
}

// ---- Codex desktop app (shares the CLI's auth.json) --------------------------

const CODEX_BUNDLE: &str = "com.openai.codex";

#[test]
fn codex_switch_closes_and_reopens_the_codex_app() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let ctx = desktop_ctx(home, true, false);
    let codex = get(&ctx, "codex");
    assert!(!codex.login_in_app(), "Codex still logs in with its CLI");

    codex_login(home, "a@x.io", "a1");
    ops::save(&ctx, &codex, "a", false, None).unwrap();
    codex_login(home, "b@x.io", "b1");
    ops::save(&ctx, &codex, "b", false, None).unwrap();
    assert!(ctx.apps.log().is_empty(), "saving never closes the app");

    let report = ops::switch(&ctx, &codex, "a", false).unwrap();
    assert_eq!(read(&codex_auth(home))["email"], "a@x.io");
    assert_eq!(
        ctx.apps.log(),
        [format!("quit {CODEX_BUNDLE}"), format!("launch {CODEX_BUNDLE}")]
    );
    assert_eq!(report.restarted_app.as_deref(), Some("ChatGPT"));

    // Already on "a": nothing to do, so the app is left alone.
    assert!(ops::switch(&ctx, &codex, "a", false).unwrap().already_active);
    assert_eq!(ctx.apps.log().len(), 2);
}

#[test]
fn codex_switch_with_the_app_closed_does_not_start_it() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let ctx = desktop_ctx(home, false, false);
    let codex = get(&ctx, "codex");
    codex_login(home, "a@x.io", "a1");
    ops::save(&ctx, &codex, "a", false, None).unwrap();
    codex_login(home, "b@x.io", "b1");
    ops::save(&ctx, &codex, "b", false, None).unwrap();

    let report = ops::switch(&ctx, &codex, "a", false).unwrap();
    assert_eq!(read(&codex_auth(home))["email"], "a@x.io");
    assert!(ctx.apps.log().is_empty());
    assert!(report.restarted_app.is_none());
}

#[test]
fn codex_switch_changes_nothing_when_the_app_will_not_quit() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut ctx = desktop_ctx(home, true, true);
    ctx.set_var("AIOM_QUIT_TIMEOUT_SECS", "1");
    let codex = get(&ctx, "codex");
    codex_login(home, "a@x.io", "a1");
    ops::save(&ctx, &codex, "a", false, None).unwrap();
    codex_login(home, "b@x.io", "b1");
    ops::save(&ctx, &codex, "b", false, None).unwrap();

    assert!(ops::switch(&ctx, &codex, "a", false).is_err());
    assert_eq!(read(&codex_auth(home))["email"], "b@x.io");
    assert_eq!(store::active(&ctx, "codex").unwrap().as_deref(), Some("b"));
}

#[cfg(unix)]
#[test]
fn codex_login_keeps_the_app_closed_until_it_is_done() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut ctx = desktop_ctx(home, true, false);
    let bin = home.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let script = bin.join("codex");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s' '{{\"email\":\"new@x.io\",\"tokens\":{{\"access_token\":\"n1\"}}}}' > '{}'\n",
            codex_auth(home).display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    ctx.set_var("PATH", &bin.display().to_string());
    let codex = get(&ctx, "codex");
    codex_login(home, "old@x.io", "o1");
    ops::save(&ctx, &codex, "old", false, None).unwrap();

    let (meta, _) = ops::login(&ctx, &codex, "new", false).unwrap();
    assert_eq!(meta.identity.as_deref(), Some("new@x.io"));
    assert_eq!(
        ctx.apps.log(),
        [format!("quit {CODEX_BUNDLE}"), format!("launch {CODEX_BUNDLE}")]
    );
    assert_eq!(store::active(&ctx, "codex").unwrap().as_deref(), Some("new"));
}

#[cfg(unix)]
#[test]
fn signing_in_again_to_another_account_saves_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut ctx = desktop_ctx(home, false, false);
    let bin = home.join("bin");
    fs::create_dir_all(&bin).unwrap();
    // The browser is still signed in to "other": that is who comes back.
    let script = bin.join("codex");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s' '{{\"email\":\"other@x.io\",\"tokens\":{{\"access_token\":\"x1\"}}}}' > '{}'\n",
            codex_auth(home).display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    ctx.set_var("PATH", &bin.display().to_string());
    let codex = get(&ctx, "codex");
    codex_login(home, "mine@x.io", "m1");
    ops::save(&ctx, &codex, "mine", false, None).unwrap();
    codex_login(home, "live@x.io", "l1");
    ops::save(&ctx, &codex, "live", false, None).unwrap();
    let saved = fs::read(home.join(".aiom/profiles/codex/mine/auth.json")).unwrap();

    let err = ops::login(&ctx, &codex, "mine", true).unwrap_err().to_string();
    assert!(err.contains("signed in as other@x.io"), "{err}");
    assert!(err.contains("mine@x.io"), "{err}");
    assert_eq!(fs::read(home.join(".aiom/profiles/codex/mine/auth.json")).unwrap(), saved, "not overwritten");
    let mine = store::load_meta(&ctx, "codex", "mine").unwrap().unwrap();
    assert_eq!(mine.identity.as_deref(), Some("mine@x.io"));
    assert_eq!(read(&codex_auth(home))["email"], "live@x.io", "the previous login is back");
    assert_eq!(store::active(&ctx, "codex").unwrap().as_deref(), Some("live"));

    // Signing in to the right account replaces the saved login as before.
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s' '{{\"email\":\"MINE@x.io\",\"tokens\":{{\"access_token\":\"m2\"}}}}' > '{}'\n",
            codex_auth(home).display()
        ),
    )
    .unwrap();
    let (meta, _) = ops::login(&ctx, &codex, "mine", true).unwrap();
    assert_eq!(meta.name, "mine");
    assert_eq!(read(&home.join(".aiom/profiles/codex/mine/auth.json"))["tokens"]["access_token"], "m2");
}

// ---- usage limits ------------------------------------------------------------

/// A one-shot HTTP server standing in for the usage service: answers
/// `requests` requests according to the bearer token, and returns the
/// tokens it saw.
fn usage_server(requests: usize) -> (String, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/backend-api/wham/usage", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for stream in listener.incoming().take(requests) {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut token, mut account, mut path) = (String::new(), String::new(), String::new());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some(rest) = line.strip_prefix("GET ") {
                    path = rest.split(' ').next().unwrap_or_default().to_string();
                }
                let lower = line.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("authorization: bearer ") {
                    token = v.trim().to_string();
                }
                if let Some(v) = lower.strip_prefix("chatgpt-account-id: ") {
                    account = v.trim().to_string();
                }
                if let Some(v) = lower.strip_prefix("anthropic-beta: ") {
                    account = format!("beta={}", v.trim());
                }
            }
            let (status, body) = if path.ends_with("/rate-limit-reset-credits") {
                ("200 OK", json!({"credits": [
                    {"status": "available", "expires_at": "2026-12-12T21:49:57.693151Z"},
                    {"status": "available", "expires_at": "2026-11-30T20:19:03.889859Z"},
                    {"status": "redeemed", "expires_at": "2026-11-20T00:00:00Z"}
                ], "available_count": 2}))
            } else {
                match token.as_str() {
                "a1" => ("200 OK", json!({"plan_type": "plus", "rate_limit": {"limit_reached": false,
                    "primary_window": {"used_percent": 25, "limit_window_seconds": 18000, "reset_at": 5000}}})),
                "claude-t" => ("200 OK", json!({
                    "five_hour": {"utilization": 52.0, "resets_at": "2026-11-22T17:20:00.44+00:00"},
                    "seven_day": {"utilization": 36.0, "resets_at": "2026-11-22T16:00:00Z"},
                    "seven_day_opus": null})),
                "b2" => ("200 OK", json!({"plan_type": "pro", "rate_limit": {"limit_reached": true,
                    "secondary_window": {"used_percent": 100, "limit_window_seconds": 604800, "reset_at": 9000}},
                    "rate_limit_reset_credits": {"available_count": 2, "applicable_available_count": 1}})),
                _ => ("401 Unauthorized", json!({"error": "bad token"})),
                }
            };
            let body = body.to_string();
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            seen.push(format!("{path} {token}/{account}"));
        }
        seen.sort();
        seen
    });
    (url, handle)
}

#[test]
fn usage_uses_the_freshest_login_of_each_account() {
    use aiom::usage::{self, AccountUsage};
    let (dir, mut ctx) = setup(false);
    let home = dir.path();
    let codex = get(&ctx, "codex");
    let (url, server) = usage_server(4);
    ctx.set_var("AIOM_CODEX_USAGE_URL", &url);

    codex_login(home, "a@x.io", "a1");
    ops::save(&ctx, &codex, "a", false, None).unwrap();
    codex_login(home, "c@x.io", "c-revoked");
    ops::save(&ctx, &codex, "c", false, None).unwrap();
    codex_login(home, "b@x.io", "b1");
    ops::save(&ctx, &codex, "b", false, None).unwrap();
    // The CLI refreshes b's token in place; the snapshot still has b1.
    write(
        &codex_auth(home),
        &json!({"email": "b@x.io", "tokens": {"access_token": "b2", "account_id": "acct-b"}}),
    );

    let reports = usage::accounts(&ctx, &codex).unwrap().unwrap();
    assert_eq!(
        server.join().unwrap(),
        ["/backend-api/wham/rate-limit-reset-credits b2/acct-b", "/backend-api/wham/usage a1/", "/backend-api/wham/usage b2/acct-b", "/backend-api/wham/usage c-revoked/"]
    );
    let by_name = |name: &str| reports.iter().find(|r| r.name == name).unwrap();

    let AccountUsage::Ok { usage: a } = &by_name("a").usage else { panic!("a: {:?}", by_name("a")) };
    assert_eq!(a.plan.as_deref(), Some("plus"));
    assert_eq!(a.windows[0].minutes, 300);
    assert_eq!(a.windows[0].used_percent, 25.0);
    assert!(!a.limit_reached);

    assert!(by_name("b").active);
    let AccountUsage::Ok { usage: b } = &by_name("b").usage else { panic!("b: {:?}", by_name("b")) };
    assert!(b.limit_reached);
    let v = b.reset_vouchers.as_ref().unwrap();
    assert_eq!((v.available, v.usable_now), (2, 1));
    assert_eq!(v.expires, [1_796_069_943, 1_797_112_197], "read from the voucher list");
    assert_eq!(a.reset_vouchers, None);
    assert_eq!(b.windows[0].minutes, 10_080);

    assert_eq!(by_name("c").usage, AccountUsage::Expired);
    // Looking up usage never changes a saved login.
    assert_eq!(read(&codex_auth(home))["tokens"]["access_token"], "b2");
}

#[test]
fn claude_code_usage_reads_the_saved_credentials() {
    use aiom::usage::{self, AccountUsage};
    let (dir, mut ctx) = setup(false);
    let home = dir.path();
    let claude = get(&ctx, "claude");
    let (url, server) = usage_server(1);
    ctx.set_var("AIOM_CLAUDE_USAGE_URL", &url);

    let far = (aiom::util::now_secs() + 3600) * 1000;
    write(
        &home.join(".claude/.credentials.json"),
        &json!({"claudeAiOauth": {"accessToken": "claude-t", "expiresAt": far, "subscriptionType": "max"}}),
    );
    write(&home.join(".claude.json"), &json!({"oauthAccount": {"emailAddress": "me@x.io"}}));
    ops::save(&ctx, &claude, "me", false, None).unwrap();
    // Logged in elsewhere since: the saved account must be asked with its
    // own, saved token, not the live one.
    write(
        &home.join(".claude/.credentials.json"),
        &json!({"claudeAiOauth": {"accessToken": "someone-else", "expiresAt": far}}),
    );
    write(&home.join(".claude.json"), &json!({"oauthAccount": {"emailAddress": "other@x.io"}}));

    let reports = usage::accounts(&ctx, &claude).unwrap().unwrap();
    // Checked before waiting for the server, which waits for a request.
    let AccountUsage::Ok { usage } = &reports[0].usage else { panic!("{:?}", reports[0]) };
    assert_eq!(
        server.join().unwrap(),
        ["/backend-api/wham/usage claude-t/beta=oauth-2025-04-20"]
    );
    assert_eq!(usage.plan.as_deref(), Some("max"));
    assert_eq!(usage.windows.len(), 2);
    assert_eq!(usage.windows[0].used_percent, 52.0);
    assert_eq!(usage.windows[1].minutes, 10_080);
    assert!(!usage.limit_reached);
}

// ---- Antigravity (login in the keychain, go-keyring format) -----------------

const AGY_BUNDLE: &str = "com.google.antigravity";

fn b64(bytes: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |n, &b| (n << 8) | b as u32) << (8 * (3 - chunk.len()));
        for i in 0..4 {
            out.push(if i <= chunk.len() { T[((n >> (18 - 6 * i)) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

fn agy_dir(home: &Path) -> PathBuf {
    home.join("Library/Application Support/Antigravity")
}

/// Sign Antigravity in as `who`, the way its Go backend stores the login.
fn agy_login(ctx: &Ctx, who: &str) {
    let login = json!({
        "token": {"access_token": format!("at-{who}"), "refresh_token": format!("rt-{who}"), "token_type": "Bearer"},
        "auth_method": "consumer",
        "id_token_email": format!("{who}@gmail.com"),
    });
    let value = format!("go-keyring-base64:{}", b64(login.to_string().as_bytes()));
    ctx.secrets.set("gemini", "antigravity", &value).unwrap();
    let dir = agy_dir(&ctx.home);
    let mut storage = fs::read_to_string(dir.join("app_storage.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or_else(|| json!({"zoomLevel": "-1"}));
    storage["agy.onboarding.lastLoginUsername"] = json!(format!("{who}@gmail.com"));
    write(&dir.join("app_storage.json"), &storage);
    fs::write(dir.join("credential-user-scope"), format!("scope-{who}")).unwrap();
}

fn agy_live(ctx: &Ctx) -> String {
    let raw = ctx.secrets.get("gemini", "antigravity").unwrap().unwrap();
    let text = aiom::provider::keychain_text(&raw).unwrap();
    let who = serde_json::from_str::<Value>(&text).unwrap()["id_token_email"]
        .as_str()
        .unwrap()
        .trim_end_matches("@gmail.com")
        .to_string();
    let dir = agy_dir(&ctx.home);
    assert_eq!(fs::read_to_string(dir.join("credential-user-scope")).unwrap(), format!("scope-{who}"));
    assert_eq!(read(&dir.join("app_storage.json"))["agy.onboarding.lastLoginUsername"], format!("{who}@gmail.com"));
    who
}

#[test]
fn antigravity_switch_swaps_the_keychain_login_with_the_app_closed() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = Ctx::for_test(dir.path(), true);
    let apps = FakeApps::default();
    apps.running.set(true);
    ctx.apps = Box::new(apps);
    let agy = get(&ctx, "antigravity");
    assert!(agy.login_in_app());
    install_app(dir.path(), "Antigravity");

    agy_login(&ctx, "alice");
    let a = ops::adopt(&ctx, &agy).unwrap().unwrap();
    assert_eq!(a.name, "alice");
    assert_eq!(a.identity.as_deref(), Some("alice@gmail.com"));
    agy_login(&ctx, "bob");
    ops::save(&ctx, &agy, "bob", false, None).unwrap();
    assert!(ctx.apps.log().is_empty(), "saving never closes the app");

    // The app changes an unrelated setting meanwhile.
    let mut storage = read(&agy_dir(dir.path()).join("app_storage.json"));
    storage["zoomLevel"] = json!("2");
    write(&agy_dir(dir.path()).join("app_storage.json"), &storage);

    let report = ops::switch(&ctx, &agy, "alice", false).unwrap();
    assert_eq!(ctx.apps.log(), [format!("quit {AGY_BUNDLE}"), format!("launch {AGY_BUNDLE}")]);
    assert_eq!(report.restarted_app.as_deref(), Some("Antigravity"));
    assert_eq!(agy_live(&ctx), "alice");
    assert_eq!(read(&agy_dir(dir.path()).join("app_storage.json"))["zoomLevel"], "2");

    ops::switch(&ctx, &agy, "bob", false).unwrap();
    assert_eq!(agy_live(&ctx), "bob");

    // Logging out for a new account clears the keychain login only.
    ops::app_logout(&ctx, &agy, Some("carol")).unwrap();
    assert!(ctx.secrets.get("gemini", "antigravity").unwrap().is_none());
    agy_login(&ctx, "carol");
    let c = ops::adopt(&ctx, &agy).unwrap().unwrap();
    assert_eq!(c.name, "carol");
}

#[test]
fn antigravity_without_keychain_access_manages_nothing() {
    let (_dir, ctx) = setup(false);
    let agy = get(&ctx, "antigravity");
    assert!(!agy.logged_in(&ctx));
}

/// A fake Antigravity language server: answers GetUserStatus and
/// RetrieveUserQuotaSummary (404 when `summary` is None), and records the
/// method and CSRF token of each request.
fn agy_local_server(status: Value, summary: Option<Value>) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for stream in listener.incoming().take(2) {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut path, mut csrf, mut len) = (String::new(), String::new(), 0usize);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some(rest) = line.strip_prefix("POST ") {
                    path = rest.split(' ').next().unwrap_or_default().to_string();
                }
                let lower = line.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("x-codeium-csrf-token: ") {
                    csrf = v.trim().to_string();
                }
                if let Some(v) = lower.strip_prefix("content-length: ") {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; len];
            reader.read_exact(&mut body).unwrap();
            let (status_line, text) = if path.ends_with("/GetUserStatus") {
                ("200 OK", status.to_string())
            } else {
                match &summary {
                    Some(s) => ("200 OK", s.to_string()),
                    None => ("404 Not Found", "404 page not found".to_string()),
                }
            };
            write!(
                stream,
                "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            )
            .unwrap();
            seen.push(format!("{} {csrf}", path.rsplit('/').next().unwrap_or_default()));
        }
        seen
    });
    (port, handle)
}

fn agy_summary() -> Value {
    json!({"response": {"groups": [
        {"displayName": "Gemini Models", "buckets": [
            {"bucketId": "gemini-weekly", "window": "weekly", "remainingFraction": 0.65, "resetTime": "2026-12-03T07:03:20Z"},
            {"bucketId": "gemini-5h", "window": "5h", "remainingFraction": 0.9, "resetTime": "2026-11-30T08:54:13Z"}
        ]},
        {"displayName": "Claude and GPT models", "buckets": [
            {"bucketId": "3p-weekly", "window": "weekly", "remainingFraction": 0.96, "resetTime": "2026-12-06T12:45:27Z"},
            {"bucketId": "3p-5h", "window": "5h", "remainingFraction": 1}
        ]}
    ]}})
}

fn agy_status(email: &str) -> Value {
    let model = |label: &str, fraction: f64, reset: &str| {
        json!({"label": label, "modelId": label.to_lowercase(), "quotaInfo": {"remainingFraction": fraction, "resetTime": reset}})
    };
    json!({"userStatus": {
        "email": email,
        "planStatus": {"planInfo": {"planName": "Pro"}},
        "cascadeModelConfigData": {"clientModelConfigs": [
            model("Gemini 4 Neon (High)", 0.75, "2026-12-01T08:00:00Z"),
            model("Gemini 3.8 Flash (Low)", 0.75, "2026-12-01T08:00:00Z"),
            model("Orchestrator (Neon)", 0.75, "2026-12-01T08:00:00Z"),
            model("Claude Opus 5.5 (High)", 1.0, "2026-12-01T09:00:00Z"),
            model("GPT-OSS 120B (Medium)", 1.0, "2026-12-01T09:00:00Z"),
            {"label": "No quota model"}
        ]}
    }})
}

#[test]
fn antigravity_usage_asks_the_running_app() {
    use aiom::usage::{self, AccountUsage};
    let dir = tempfile::tempdir().unwrap();
    let ctx = Ctx::for_test(dir.path(), true);
    let agy = get(&ctx, "antigravity");
    agy_login(&ctx, "alice");
    ops::adopt(&ctx, &agy).unwrap().unwrap();
    agy_login(&ctx, "bob");
    ops::adopt(&ctx, &agy).unwrap().unwrap();
    ops::switch(&ctx, &agy, "alice", false).unwrap();

    let (port, server) = agy_local_server(agy_status("Alice@gmail.com"), Some(agy_summary()));
    write(
        &dir.path().join(format!(".gemini/antigravity/daemon/hub_{port}.json")),
        &json!({"pid": 1, "httpsPort": 1, "httpPort": port, "lsVersion": "2.36.0", "csrfToken": "csrf-1"}),
    );
    let reports = usage::accounts(&ctx, &agy).unwrap().unwrap();
    let by = |n: &str| reports.iter().find(|r| r.name == n).unwrap().usage.clone();
    let AccountUsage::Ok { usage } = by("alice") else { panic!("{:?}", by("alice")) };
    assert_eq!(server.join().unwrap(), ["GetUserStatus csrf-1", "RetrieveUserQuotaSummary csrf-1"]);
    assert_eq!(usage.plan.as_deref(), Some("Pro"));
    // The summary's 5-hour and weekly limits per group, 5-hour first.
    let shown: Vec<(u64, String, u64)> = usage
        .windows
        .iter()
        .map(|w| (w.minutes, w.scope.clone().unwrap(), w.used_percent.round() as u64))
        .collect();
    assert_eq!(
        shown,
        [
            (300, "Gemini Models".into(), 10),
            (10_080, "Gemini Models".into(), 35),
            (300, "Claude and GPT models".into(), 0),
            (10_080, "Claude and GPT models".into(), 4),
        ]
    );
    assert_eq!(usage.windows[2].resets_at, None, "a full limit has no reset time");
    // The other account is not signed in to Antigravity: not asked.
    assert_eq!(
        by("bob"),
        AccountUsage::Unavailable { reason: usage::ANTIGRAVITY_NOT_LIVE.into() }
    );
}

#[test]
fn antigravity_usage_when_the_app_is_closed_or_on_another_account() {
    use aiom::usage::{self, parse_antigravity_status, AccountUsage};
    let dir = tempfile::tempdir().unwrap();
    let ctx = Ctx::for_test(dir.path(), true);
    let agy = get(&ctx, "antigravity");
    agy_login(&ctx, "alice");
    ops::adopt(&ctx, &agy).unwrap().unwrap();
    // No registration: Antigravity is not running.
    let reports = usage::accounts(&ctx, &agy).unwrap().unwrap();
    assert_eq!(reports[0].usage, AccountUsage::Unavailable { reason: usage::ANTIGRAVITY_CLOSED.into() });
    // A registration left behind by an Antigravity that quit.
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    write(
        &dir.path().join(format!(".gemini/antigravity/daemon/hub_{free}.json")),
        &json!({"httpPort": free, "csrfToken": "x"}),
    );
    let reports = usage::accounts(&ctx, &agy).unwrap().unwrap();
    assert_eq!(reports[0].usage, AccountUsage::Unavailable { reason: usage::ANTIGRAVITY_CLOSED.into() });
    assert_eq!(
        parse_antigravity_status(&agy_status("someone@else.io"), "alice@gmail.com"),
        AccountUsage::Unavailable { reason: usage::ANTIGRAVITY_OTHER.into() }
    );
}

// ---- Grok usage -------------------------------------------------------------

fn grok_login(home: &Path, email: &str, key: &str, expires_at: &str) {
    write(
        &home.join(".grok/auth.json"),
        &json!({"https://auth.x.ai::client-1": {
            "key": key, "auth_mode": "oidc", "email": email, "refresh_token": "r", "expires_at": expires_at
        }}),
    );
}

/// A fake Grok billing endpoint: answers `requests` GETs, records tokens.
fn grok_server(requests: usize, body: Value) -> (String, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/billing?format=credits", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for stream in listener.incoming().take(requests) {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut token = String::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("authorization: bearer ") {
                    token = v.trim().to_string();
                }
            }
            let text = body.to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            )
            .unwrap();
            seen.push(token);
        }
        seen
    });
    (url, handle)
}

#[test]
fn grok_identity_and_usage_come_from_the_keyed_login() {
    use aiom::usage::{self, AccountUsage};
    let (dir, mut ctx) = setup(false);
    let grok = get(&ctx, "grok");
    grok_login(dir.path(), "me@x.io", "grok-key", "2099-01-01T00:00:00.5Z");
    assert_eq!(grok.live_identity(&ctx).as_deref(), Some("me@x.io"));
    ops::adopt(&ctx, &grok).unwrap().unwrap();

    let (url, server) = grok_server(1, json!({"config": {
        "currentPeriod": {"type": "USAGE_PERIOD_TYPE_WEEKLY", "start": "2026-11-28T00:00:00+00:00", "end": "2026-12-05T00:00:00+00:00"},
        "onDemandCap": {"val": 2000}, "onDemandUsed": {"val": 500}, "prepaidBalance": {"val": 0}
    }}));
    ctx.set_var("AIOM_GROK_BILLING_URL", &url);
    let reports = usage::accounts(&ctx, &grok).unwrap().unwrap();
    let AccountUsage::Ok { usage } = &reports[0].usage else { panic!("{:?}", reports[0]) };
    assert_eq!(server.join().unwrap(), ["grok-key"]);
    assert_eq!(usage.windows.len(), 1);
    assert_eq!(usage.windows[0].used_percent, 25.0);
    assert_eq!(usage.windows[0].minutes, 10_080);
    assert_eq!(usage.windows[0].scope.as_deref(), Some("on-demand"));
    assert!(!usage.limit_reached);
}

#[test]
fn grok_usage_without_an_on_demand_cap_reports_no_limit() {
    use aiom::usage::parse_grok;
    let usage = parse_grok(&json!({"config": {"onDemandCap": {"val": 0}, "onDemandUsed": {"val": 0}}}));
    assert!(usage.windows.is_empty() && !usage.limit_reached);
}

#[test]
fn grok_usage_skips_an_expired_login() {
    use aiom::usage::{self, AccountUsage};
    let (dir, ctx) = setup(false);
    let grok = get(&ctx, "grok");
    grok_login(dir.path(), "me@x.io", "old", "2000-01-01T00:00:00Z");
    ops::adopt(&ctx, &grok).unwrap().unwrap();
    let reports = usage::accounts(&ctx, &grok).unwrap().unwrap();
    assert_eq!(reports[0].usage, AccountUsage::Expired);
}

// ---- Grok Bot (desktop app) --------------------------------------------------

const GROK_BOT_BUNDLE: &str = "com.anysphere.sand";

fn grok_bot_dir(home: &Path) -> PathBuf {
    home.join("Library/Application Support/Grok Bot")
}

fn grok_bot_persistence(home: &Path) -> PathBuf {
    grok_bot_dir(home).join("sand-client-persistence")
}

/// Sign Grok Bot in as `who`, laid out the way the app stores it.
fn grok_bot_login(home: &Path, who: &str, percent: f64) {
    let dir = grok_bot_dir(home);
    let scope = format!("scope-{who}");
    let mut secrets = fs::read_to_string(dir.join("sand-secrets.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or_else(|| json!({"version": 1, "cursor-machine-id": "djEw-machine", "local-exec-file-key": "djEw-key"}));
    let accounts = json!({"active": scope, "accounts": {scope.clone(): {
        "cursor-access-token": format!("at-{who}"), "cursor-refresh-token": format!("rt-{who}"), "cursor-account-profile": "djEw-profile"
    }}});
    secrets["cursor-accounts"] = json!(accounts.to_string());
    write(&dir.join("sand-secrets.json"), &secrets);
    write(&dir.join("gateway-descriptor.json"), &json!({"version": 4, "entries": {scope.clone(): {"encrypted": format!("gw-{who}")}}}));
    fs::write(dir.join("Cookies"), format!("cookies of {who}")).unwrap();
    let persistence = grok_bot_persistence(home);
    let id = format!("grok|user_{who}");
    write(
        &aiom::provider::grok_bot_slice(&persistence, "sand.client.slice.client-meta.account-slot"),
        &json!({"schemaVersion": 1, "value": id}),
    );
    write(
        &aiom::provider::grok_bot_slice(
            &persistence,
            &format!("sand.client.slice.account.grok%7Cuser_{who}.weekly-usage.cache"),
        ),
        &json!({"schemaVersion": 3, "value": {"kind": "present", "reading": {
            "usage": {"percentUsed": percent, "nextResetMs": 1_800_000_000_000u64, "wouldRefuseSend": percent >= 100.0, "unifiedPlanName": "Premium"},
            "readAtMs": 1_790_000_000_000u64
        }}}),
    );
    let dot = home.join(".grokbot");
    let mut settings = fs::read_to_string(dot.join("settings.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or_else(|| json!({"autoUpdateWhenIdle": true}));
    settings["activeAccountScope"] = json!(scope);
    settings["hasSeenOnboardingAccountScope"] = json!(scope);
    write(&dot.join("settings.json"), &settings);
    fs::write(dot.join("local-exec-daemon-credential.json"), format!("{{\"sandSealedFile\":1,\"data\":\"cred-{who}\"}}")).unwrap();
}

fn grok_bot_live(home: &Path) -> String {
    let dir = grok_bot_dir(home);
    let secrets = read(&dir.join("sand-secrets.json"));
    let accounts: Value = serde_json::from_str(secrets["cursor-accounts"].as_str().unwrap()).unwrap();
    let who = accounts["active"].as_str().unwrap().trim_start_matches("scope-").to_string();
    assert_eq!(secrets["cursor-machine-id"], "djEw-machine", "the device id is never swapped");
    assert_eq!(fs::read_to_string(dir.join("Cookies")).unwrap(), format!("cookies of {who}"));
    assert_eq!(read(&home.join(".grokbot/settings.json"))["activeAccountScope"], format!("scope-{who}"));
    assert!(fs::read_to_string(home.join(".grokbot/local-exec-daemon-credential.json")).unwrap().contains(&format!("cred-{who}")));
    who
}

#[test]
fn grok_bot_slice_names_match_the_app() {
    let dir = Path::new("/p");
    // Seen on a real install.
    assert_eq!(
        aiom::provider::grok_bot_slice(dir, "sand.client.slice.client-meta.account-slot"),
        dir.join("onqw4zbomnwgszlooqxhg3djmnss4y3mnfsw45bnnvsxiyjomfrwg33vnz2c243mn52a.blob")
    );
}

#[test]
fn grok_bot_switch_swaps_the_login_but_keeps_the_device() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut ctx = Ctx::for_test(home, false);
    let apps = FakeApps::default();
    apps.running.set(true);
    ctx.apps = Box::new(apps);
    let bot = get(&ctx, "grok-bot");
    assert!(bot.login_in_app());
    install_app(home, "Grok Bot");

    grok_bot_login(home, "alice", 10.0);
    assert_eq!(bot.live_identity(&ctx).as_deref(), Some("grok|user_alice"));
    ops::save(&ctx, &bot, "alice", false, None).unwrap();
    grok_bot_login(home, "bob", 100.0);
    ops::save(&ctx, &bot, "bob", false, None).unwrap();
    assert!(ctx.apps.log().is_empty(), "saving never closes the app");

    // The app changes an unrelated setting meanwhile.
    let mut settings = read(&home.join(".grokbot/settings.json"));
    settings["autoUpdateWhenIdle"] = json!(false);
    write(&home.join(".grokbot/settings.json"), &settings);

    let report = ops::switch(&ctx, &bot, "alice", false).unwrap();
    assert_eq!(ctx.apps.log(), [format!("quit {GROK_BOT_BUNDLE}"), format!("launch {GROK_BOT_BUNDLE}")]);
    assert_eq!(report.restarted_app.as_deref(), Some("Grok Bot"));
    assert_eq!(grok_bot_live(home), "alice");
    assert_eq!(read(&home.join(".grokbot/settings.json"))["autoUpdateWhenIdle"], false);

    // Both accounts' usage comes from the app's per-account cache.
    let reports = aiom::usage::accounts(&ctx, &bot).unwrap().unwrap();
    let by = |n: &str| reports.iter().find(|r| r.name == n).unwrap().usage.clone();
    let aiom::usage::AccountUsage::Ok { usage: a } = by("alice") else { panic!() };
    assert_eq!(a.windows[0].used_percent, 10.0);
    assert_eq!(a.plan.as_deref(), Some("Premium"));
    assert_eq!(a.as_of, Some(1_790_000_000));
    let aiom::usage::AccountUsage::Ok { usage: b } = by("bob") else { panic!() };
    assert!(b.limit_reached);

    ops::switch(&ctx, &bot, "bob", false).unwrap();
    assert_eq!(grok_bot_live(home), "bob");

    // Logging out for a new account keeps the device's machine id.
    ops::app_logout(&ctx, &bot, Some("carol")).unwrap();
    let secrets = read(&grok_bot_dir(home).join("sand-secrets.json"));
    assert!(secrets.get("cursor-accounts").is_none());
    assert_eq!(secrets["cursor-machine-id"], "djEw-machine");
}

#[test]
fn grok_bot_usage_without_a_cache_says_so() {
    use aiom::usage::AccountUsage;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let ctx = Ctx::for_test(home, false);
    let bot = get(&ctx, "grok-bot");
    grok_bot_login(home, "dave", 5.0);
    ops::save(&ctx, &bot, "dave", false, None).unwrap();
    fs::remove_dir_all(grok_bot_persistence(home)).unwrap();
    fs::create_dir_all(grok_bot_persistence(home)).unwrap();
    let reports = aiom::usage::accounts(&ctx, &bot).unwrap().unwrap();
    assert!(matches!(reports[0].usage, AccountUsage::Unavailable { .. }));
}

// ---- Grok Build (xAI's build of the Cursor editor) ---------------------------

const GROK_BUILD_BUNDLE: &str = "com.todesktop.230313mzl4w4u92";

fn grok_build_db(home: &Path) -> PathBuf {
    home.join("Library/Application Support/Cursor/User/globalStorage/state.vscdb")
}

fn grok_build_open(home: &Path) -> rusqlite::Connection {
    let path = grok_build_db(home);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);
         PRAGMA journal_mode = WAL;",
    )
    .unwrap();
    db
}

fn grok_build_set(db: &rusqlite::Connection, key: &str, value: &str) {
    db.execute("INSERT INTO ItemTable VALUES (?1, ?2)", rusqlite::params![key, value]).unwrap();
}

fn grok_build_get(home: &Path, key: &str) -> Option<String> {
    grok_build_open(home)
        .query_row("SELECT CAST(value AS TEXT) FROM ItemTable WHERE key = ?1", [key], |r| r.get(0))
        .ok()
}

/// Sign Grok Build in as `who`, the way the editor stores its login.
fn grok_build_login(home: &Path, who: &str) {
    let db = grok_build_open(home);
    db.execute("DELETE FROM ItemTable WHERE key LIKE 'cursorAuth/%'", []).unwrap();
    let id = format!("grok|user_{who}");
    grok_build_set(&db, "cursorAuth/accessToken", &format!("cursor-enc:at-{who}"));
    grok_build_set(&db, "cursorAuth/refreshToken", &format!("cursor-enc:rt-{who}"));
    grok_build_set(&db, "cursorAuth/cachedEmail", &format!("{who}@x.io"));
    grok_build_set(&db, "cursorAuth/cachedScopedProfile", &json!({"authId": id, "displayName": who}).to_string());
    grok_build_set(&db, "cursorAuth/stripeMembershipAuthId", &id);
    grok_build_set(&db, "cursorAuth/storedServerBackendUrl", "https://api2.cursor.sh");
    if who == "bob" {
        grok_build_set(&db, "cursorAuth/openAIKey", "sk-bob");
    }
}

#[test]
fn grok_build_switch_swaps_only_the_login_rows() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut ctx = Ctx::for_test(home, false);
    let apps = FakeApps::default();
    apps.running.set(true);
    ctx.apps = Box::new(apps);
    let build = get(&ctx, "grok-build");
    assert!(build.login_in_app());
    install_app(home, "Grok Build");
    assert!(!build.logged_in(&ctx), "no database yet");

    grok_build_set(&grok_build_open(home), "workbench.colorTheme", "dark");
    grok_build_login(home, "alice");
    assert_eq!(build.live_identity(&ctx).as_deref(), Some("grok|user_alice"));
    assert_eq!(build.live_label(&ctx).as_deref(), Some("alice@x.io"));
    ops::save(&ctx, &build, "alice", false, None).unwrap();
    grok_build_login(home, "bob");
    ops::save(&ctx, &build, "bob", false, None).unwrap();
    assert!(ctx.apps.log().is_empty(), "saving never closes the app");

    // The editor changes a setting meanwhile.
    grok_build_set(&grok_build_open(home), "workbench.colorTheme", "light");

    let report = ops::switch(&ctx, &build, "alice", false).unwrap();
    assert_eq!(ctx.apps.log(), [format!("quit {GROK_BUILD_BUNDLE}"), format!("launch {GROK_BUILD_BUNDLE}")]);
    assert_eq!(report.restarted_app.as_deref(), Some("Grok Build"));
    assert_eq!(build.live_identity(&ctx).as_deref(), Some("grok|user_alice"));
    assert_eq!(grok_build_get(home, "cursorAuth/refreshToken").as_deref(), Some("cursor-enc:rt-alice"));
    assert_eq!(grok_build_get(home, "cursorAuth/openAIKey"), None, "bob's extra row went with him");
    assert_eq!(grok_build_get(home, "workbench.colorTheme").as_deref(), Some("light"));

    ops::switch(&ctx, &build, "bob", false).unwrap();
    assert_eq!(build.live_identity(&ctx).as_deref(), Some("grok|user_bob"));
    assert_eq!(grok_build_get(home, "cursorAuth/openAIKey").as_deref(), Some("sk-bob"));

    // Signing out for a new account leaves the settings alone.
    ops::app_logout(&ctx, &build, Some("carol")).unwrap();
    assert!(!build.logged_in(&ctx));
    assert_eq!(grok_build_get(home, "cursorAuth/cachedEmail"), None);
    assert_eq!(grok_build_get(home, "workbench.colorTheme").as_deref(), Some("light"));
}

#[test]
fn grok_build_shows_each_accounts_plan() {
    use aiom::usage::AccountUsage;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let ctx = Ctx::for_test(home, false);
    let build = get(&ctx, "grok-build");
    grok_build_login(home, "alice");
    let db = grok_build_open(home);
    grok_build_set(&db, "cursorAuth/stripeMembershipType", "premium");
    grok_build_set(&db, "cursorAuth/stripeSubscriptionStatus", "active");
    ops::save(&ctx, &build, "alice", false, None).unwrap();
    grok_build_login(home, "bob");
    grok_build_set(&db, "cursorAuth/stripeMembershipType", "pro");
    grok_build_set(&db, "cursorAuth/stripeSubscriptionStatus", "past_due");
    ops::save(&ctx, &build, "bob", false, None).unwrap();
    grok_build_login(home, "carol"); // signed in, plan not looked up yet
    ops::save(&ctx, &build, "carol", false, None).unwrap();

    // Read offline from each account's saved rows, the live one included.
    let reports = aiom::usage::accounts(&ctx, &build).unwrap().unwrap();
    let by = |n: &str| reports.iter().find(|r| r.name == n).unwrap().usage.clone();
    let AccountUsage::Ok { usage: a } = by("alice") else { panic!("{:?}", by("alice")) };
    assert_eq!(a.plan.as_deref(), Some("premium"));
    assert!(a.windows.is_empty());
    let AccountUsage::Ok { usage: b } = by("bob") else { panic!() };
    assert_eq!(b.plan.as_deref(), Some("pro (past_due)"));
    assert!(matches!(by("carol"), AccountUsage::Unavailable { .. }));
}

#[test]
fn grok_build_without_a_refresh_token_is_signed_out() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let ctx = Ctx::for_test(home, false);
    let build = get(&ctx, "grok-build");
    // What can stay behind after signing out of the editor.
    let db = grok_build_open(home);
    grok_build_set(&db, "cursorAuth/storedServerBackendUrl", "https://api2.cursor.sh");
    grok_build_set(&db, "cursorAuth/cachedSignUpType", "Grok");
    assert!(!build.logged_in(&ctx));
    assert_eq!(ops::adopt(&ctx, &build).unwrap().map(|a| a.name), None);
}

/// Encrypt like Electron's safeStorage on macOS and base64 the result.
fn safe_storage_encrypt(plain: &[u8], password: &str) -> String {
    use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
    let key = aiom::usage::safe_storage_key_from(password.as_bytes());
    let mut blob = b"v10".to_vec();
    blob.extend(
        cbc::Encryptor::<aes::Aes128>::new(&key.into(), &[b' '; 16].into()).encrypt_padded_vec_mut::<Pkcs7>(plain),
    );
    b64(&blob)
}

/// Give the live Grok Bot login a real encrypted profile for `email`.
fn grok_bot_profile(home: &Path, email: &str) {
    let path = grok_bot_dir(home).join("sand-secrets.json");
    let mut secrets = read(&path);
    let mut accounts: Value = serde_json::from_str(secrets["cursor-accounts"].as_str().unwrap()).unwrap();
    let active = accounts["active"].as_str().unwrap().to_string();
    let profile = json!({"id": "u1", "email": email, "name": "Someone"}).to_string();
    accounts["accounts"][&active]["cursor-account-profile"] = json!(safe_storage_encrypt(profile.as_bytes(), "bot-pw"));
    secrets["cursor-accounts"] = json!(accounts.to_string());
    write(&path, &secrets);
}

#[test]
fn grok_bot_shows_the_email_from_its_encrypted_profile() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let ctx = Ctx::for_test(home, false);
    ctx.secrets.set("Grok Bot Safe Storage", "Grok Bot Key", "bot-pw").unwrap();
    let bot = get(&ctx, "grok-bot");

    grok_bot_login(home, "alice", 1.0);
    grok_bot_profile(home, "alice@x.io");
    assert_eq!(bot.live_label(&ctx).as_deref(), Some("alice@x.io"));
    let a = ops::adopt(&ctx, &bot).unwrap().unwrap();
    assert_eq!(a.name, "alice", "named after the email");
    assert_eq!(a.label.as_deref(), Some("alice@x.io"));
    assert_eq!(a.identity.as_deref(), Some("grok|user_alice"), "still told apart by the account id");

    // An account saved before emails were read gets its email from its
    // snapshot, while another account is live.
    grok_bot_login(home, "bob", 1.0);
    grok_bot_profile(home, "bob@x.io");
    ops::save(&ctx, &bot, "bob", false, None).unwrap();
    let mut meta = store::load_meta(&ctx, "grok-bot", "alice").unwrap().unwrap();
    meta.label = None;
    store::save_meta(&ctx, &meta).unwrap();
    assert_eq!(ops::backfill_label(&ctx, &bot, "alice").unwrap().as_deref(), Some("alice@x.io"));
}

#[test]
fn grok_bot_without_its_keychain_key_shows_no_email() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let ctx = Ctx::for_test(home, false);
    let bot = get(&ctx, "grok-bot");
    grok_bot_login(home, "carol", 1.0);
    grok_bot_profile(home, "carol@x.io");
    assert_eq!(bot.live_label(&ctx), None);
    assert_eq!(bot.live_identity(&ctx).as_deref(), Some("grok|user_carol"));
}

// ---- OpenCode 2.x (logins in SQLite, a background service) -------------------

fn opencode_db(home: &Path) -> PathBuf {
    home.join(".local/share/opencode/opencode.db")
}

/// Create OpenCode's database (only the tables that matter) and a fake
/// `opencode` on PATH for the service commands.
fn opencode_setup(home: &Path, ctx: &mut Ctx) {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(opencode_db(home).parent().unwrap()).unwrap();
    let db = rusqlite::Connection::open(opencode_db(home)).unwrap();
    db.execute_batch(
        "CREATE TABLE account (id TEXT PRIMARY KEY, email TEXT NOT NULL, url TEXT NOT NULL, access_token TEXT NOT NULL, refresh_token TEXT NOT NULL, token_expiry INTEGER, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL);
         CREATE TABLE control_account (email TEXT NOT NULL, url TEXT NOT NULL, access_token TEXT NOT NULL, refresh_token TEXT NOT NULL, token_expiry INTEGER, active INTEGER NOT NULL, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL, PRIMARY KEY (email, url));
         CREATE TABLE credential (id TEXT PRIMARY KEY, integration_id TEXT, label TEXT NOT NULL, value TEXT NOT NULL, connector_id TEXT, method_id TEXT, active INTEGER, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL);
         CREATE TABLE account_state (id INTEGER PRIMARY KEY, active_account_id TEXT, active_org_id TEXT);
         CREATE TABLE session_v2 (id TEXT PRIMARY KEY, title TEXT);
         INSERT INTO session_v2 VALUES ('s1', 'my session');
         PRAGMA journal_mode = WAL;",
    )
    .unwrap();
    let bin = home.join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("opencode"), "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(bin.join("opencode"), fs::Permissions::from_mode(0o755)).unwrap();
    ctx.set_var("PATH", &bin.display().to_string());
}

/// Sign OpenCode in to the Console as `who`.
fn opencode_login(home: &Path, who: &str, token: &str, expires_ms: u64) {
    let db = rusqlite::Connection::open(opencode_db(home)).unwrap();
    db.execute("DELETE FROM credential", []).unwrap();
    let value = json!({"type": "oauth", "methodID": "device", "access": token, "refresh": "r", "expires": expires_ms,
        "metadata": {"server": "https://opencode.ai/console", "accountID": format!("user_{who}"), "email": format!("{who}@x.io"), "orgID": format!("org_{who}"), "orgName": "Personal"}});
    db.execute(
        "INSERT INTO credential VALUES (?1, 'opencode', 'Personal', ?2, NULL, NULL, 1, 1, 1)",
        rusqlite::params![format!("cred_{who}"), value.to_string()],
    )
    .unwrap();
}

fn opencode_live_token(home: &Path) -> String {
    let db = rusqlite::Connection::open(opencode_db(home)).unwrap();
    let value: String = db.query_row("SELECT value FROM credential", [], |r| r.get(0)).unwrap();
    serde_json::from_str::<Value>(&value).unwrap()["access"].as_str().unwrap().to_string()
}

fn opencode_service(home: &Path, ctx: &mut Ctx, running: bool, refuse: bool) {
    write(
        &home.join(".local/state/opencode/service.json"),
        &json!({"id": "svc", "version": "2.4.2", "url": "http://127.0.0.1:1", "pid": 4242}),
    );
    let apps = FakeApps::default();
    if running {
        apps.pids.borrow_mut().push(4242);
    }
    apps.refuse_stop.set(refuse);
    ctx.apps = Box::new(apps);
}

#[test]
fn opencode_switch_swaps_login_rows_with_the_service_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut ctx = Ctx::for_test(home, false);
    opencode_setup(home, &mut ctx);
    opencode_service(home, &mut ctx, true, false);
    let oc = get(&ctx, "opencode");

    let far = (aiom::util::now_secs() + 86_400) * 1000;
    opencode_login(home, "alice", "tok-a", far);
    assert_eq!(oc.live_identity(&ctx).as_deref(), Some("alice@x.io"));
    let a = ops::adopt(&ctx, &oc).unwrap().unwrap();
    assert_eq!(a.name, "alice");
    opencode_login(home, "bob", "tok-b", far);
    ops::save(&ctx, &oc, "bob", false, None).unwrap();
    assert!(ctx.apps.log().is_empty(), "saving leaves the service alone");

    ops::switch(&ctx, &oc, "alice", false).unwrap();
    assert_eq!(ctx.apps.log(), ["run opencode service stop", "run opencode service start"]);
    assert_eq!(opencode_live_token(home), "tok-a");
    assert_eq!(oc.live_identity(&ctx).as_deref(), Some("alice@x.io"));
    let db = rusqlite::Connection::open(opencode_db(home)).unwrap();
    let title: String = db.query_row("SELECT title FROM session_v2", [], |r| r.get(0)).unwrap();
    assert_eq!(title, "my session", "sessions are not part of the login");

    ops::switch(&ctx, &oc, "bob", false).unwrap();
    assert_eq!(opencode_live_token(home), "tok-b");
}

#[test]
fn opencode_switch_with_the_service_stopped_does_not_start_it() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut ctx = Ctx::for_test(home, false);
    opencode_setup(home, &mut ctx);
    opencode_service(home, &mut ctx, false, false);
    let oc = get(&ctx, "opencode");
    let far = (aiom::util::now_secs() + 86_400) * 1000;
    opencode_login(home, "alice", "tok-a", far);
    ops::save(&ctx, &oc, "alice", false, None).unwrap();
    opencode_login(home, "bob", "tok-b", far);
    ops::save(&ctx, &oc, "bob", false, None).unwrap();
    ops::switch(&ctx, &oc, "alice", false).unwrap();
    assert!(ctx.apps.log().is_empty());
    assert_eq!(opencode_live_token(home), "tok-a");
}

#[test]
fn opencode_switch_changes_nothing_when_the_service_will_not_stop() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut ctx = Ctx::for_test(home, false);
    opencode_setup(home, &mut ctx);
    opencode_service(home, &mut ctx, true, true);
    ctx.set_var("AIOM_QUIT_TIMEOUT_SECS", "1");
    let oc = get(&ctx, "opencode");
    let far = (aiom::util::now_secs() + 86_400) * 1000;
    opencode_login(home, "alice", "tok-a", far);
    ops::save(&ctx, &oc, "alice", false, None).unwrap();
    opencode_login(home, "bob", "tok-b", far);
    ops::save(&ctx, &oc, "bob", false, None).unwrap();
    assert!(ops::switch(&ctx, &oc, "alice", false).is_err());
    assert_eq!(opencode_live_token(home), "tok-b");
    assert_eq!(store::active(&ctx, "opencode").unwrap().as_deref(), Some("bob"));
}

/// A fake OpenCode site: answers GETs by path, records path and token.
fn opencode_server(requests: usize, go: Option<Value>, budgets: Value) -> (String, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for stream in listener.incoming().take(requests) {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut path, mut token, mut org) = (String::new(), String::new(), String::new());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some(rest) = line.strip_prefix("GET ") {
                    path = rest.split(' ').next().unwrap_or_default().to_string();
                }
                let lower = line.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("authorization: bearer ") {
                    token = v.trim().to_string();
                }
                if let Some(v) = lower.strip_prefix("x-opencode-org-id: ") {
                    org = format!(" org={}", v.trim());
                }
            }
            let (status, body) = if path.ends_with("/zen/go/v1/usage") {
                match &go {
                    Some(go) => ("200 OK", go.to_string()),
                    None => ("403 Forbidden", json!({"type": "error", "error": {"message": "OpenCode Go subscription required."}}).to_string()),
                }
            } else {
                ("200 OK", budgets.to_string())
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            seen.push(format!("{path} {token}{org}"));
        }
        seen.sort();
        seen
    });
    (url, handle)
}

#[test]
fn opencode_usage_shows_go_and_budgets() {
    use aiom::usage::{self, AccountUsage};
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut ctx = Ctx::for_test(home, false);
    opencode_setup(home, &mut ctx);
    let oc = get(&ctx, "opencode");
    opencode_login(home, "alice", "tok-a", (aiom::util::now_secs() + 86_400) * 1000);
    ops::save(&ctx, &oc, "alice", false, None).unwrap();

    let go = json!({"usage": {
        "rolling": {"status": "ok", "percent": 40, "resetsAt": "2026-12-01T00:00:00Z"},
        "weekly": {"status": "ok", "percent": 70, "resetsAt": "2026-12-05T00:00:00Z"},
        "monthly": {"status": "rate-limited", "percent": 100, "resetsAt": "2026-12-31T00:00:00Z"}}});
    let budgets = json!([{"ruleID": "r1", "limitDollars": 50, "spentDollars": 12.5, "per": "month", "resetsAt": "2026-12-31T00:00:00Z"}]);
    let (url, server) = opencode_server(2, Some(go), budgets);
    ctx.set_var("AIOM_OPENCODE_URL", &url);

    let reports = usage::accounts(&ctx, &oc).unwrap().unwrap();
    let AccountUsage::Ok { usage } = &reports[0].usage else { panic!("{:?}", reports[0]) };
    assert_eq!(
        server.join().unwrap(),
        ["/console/api/policies/current-budgets tok-a", "/zen/go/v1/usage tok-a org=org_alice"]
    );
    assert_eq!(usage.plan.as_deref(), Some("OpenCode Go"));
    assert_eq!(usage.windows.len(), 4);
    assert_eq!(usage.windows[1].minutes, 10_080);
    assert_eq!(usage.windows[1].used_percent, 70.0);
    assert_eq!(usage.windows[3].used_percent, 25.0);
    assert!(usage.windows[3].scope.as_deref().unwrap().starts_with("budget $12.50/$50.00"));
    assert!(usage.limit_reached, "the monthly window is rate-limited");
}

#[test]
fn opencode_usage_without_go_or_budgets_says_so() {
    use aiom::usage::{self, AccountUsage};
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut ctx = Ctx::for_test(home, false);
    opencode_setup(home, &mut ctx);
    let oc = get(&ctx, "opencode");
    opencode_login(home, "alice", "tok-a", (aiom::util::now_secs() + 86_400) * 1000);
    ops::save(&ctx, &oc, "alice", false, None).unwrap();
    let (url, server) = opencode_server(2, None, json!([]));
    ctx.set_var("AIOM_OPENCODE_URL", &url);
    let reports = usage::accounts(&ctx, &oc).unwrap().unwrap();
    assert!(matches!(reports[0].usage, AccountUsage::Unavailable { .. }), "{:?}", reports[0]);
    server.join().unwrap();
}

#[test]
fn opencode_usage_skips_an_expired_login() {
    use aiom::usage::{self, AccountUsage};
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut ctx = Ctx::for_test(home, false);
    opencode_setup(home, &mut ctx);
    let oc = get(&ctx, "opencode");
    opencode_login(home, "alice", "old", 1_000);
    ops::save(&ctx, &oc, "alice", false, None).unwrap();
    let reports = usage::accounts(&ctx, &oc).unwrap().unwrap();
    assert_eq!(reports[0].usage, AccountUsage::Expired);
}

const OPENCODE_APP: &str = "ai.opencode.desktop";

#[test]
fn opencode_switch_closes_and_reopens_the_desktop_app() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut ctx = Ctx::for_test(home, false);
    opencode_setup(home, &mut ctx);
    opencode_service(home, &mut ctx, true, false);
    let oc = get(&ctx, "opencode");
    assert!(!oc.login_in_app(), "OpenCode still logs in with its CLI");
    let far = (aiom::util::now_secs() + 86_400) * 1000;
    opencode_login(home, "alice", "tok-a", far);
    ops::save(&ctx, &oc, "alice", false, None).unwrap();
    opencode_login(home, "bob", "tok-b", far);
    ops::save(&ctx, &oc, "bob", false, None).unwrap();

    // The app is open and runs the background service.
    let apps = FakeApps::default();
    apps.running.set(true);
    apps.pids.borrow_mut().push(4242);
    ctx.apps = Box::new(apps);

    let report = ops::switch(&ctx, &oc, "alice", false).unwrap();
    assert_eq!(
        ctx.apps.log(),
        [format!("quit {OPENCODE_APP}"), "run opencode service stop".into(), format!("launch {OPENCODE_APP}")],
        "the reopened app starts its own service"
    );
    assert_eq!(report.restarted_app.as_deref(), Some("OpenCode"));
    assert_eq!(opencode_live_token(home), "tok-a");
}

#[test]
fn opencode_without_its_cli_stops_the_service_with_the_apps_copy() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut ctx = Ctx::for_test(home, false);
    opencode_setup(home, &mut ctx);
    ctx.set_var("PATH", "/nonexistent");
    let cli = home.join("Library/Application Support/ai.opencode.desktop/cli/2.4.3-arm64");
    fs::create_dir_all(&cli).unwrap();
    fs::write(cli.join("opencode-cli"), "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(cli.join("opencode-cli"), fs::Permissions::from_mode(0o755)).unwrap();
    opencode_service(home, &mut ctx, true, false);
    let oc = get(&ctx, "opencode");
    let far = (aiom::util::now_secs() + 86_400) * 1000;
    opencode_login(home, "alice", "tok-a", far);
    ops::save(&ctx, &oc, "alice", false, None).unwrap();
    opencode_login(home, "bob", "tok-b", far);
    ops::save(&ctx, &oc, "bob", false, None).unwrap();

    ops::switch(&ctx, &oc, "alice", false).unwrap();
    assert_eq!(ctx.apps.log(), ["run opencode-cli service stop", "run opencode-cli service start"]);
    assert_eq!(opencode_live_token(home), "tok-a");
}

/// A stand-in for Antigravity's CLI that answers `usage` with `body`.
fn fake_agy(home: &Path, ctx: &mut Ctx, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    let bin = home.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let script = format!("#!/bin/sh\n[ \"$*\" = \"usage --output-format json\" ] || exit 2\ncat <<'END'\n{body}\nEND\n");
    fs::write(bin.join("agy"), script).unwrap();
    fs::set_permissions(bin.join("agy"), fs::Permissions::from_mode(0o755)).unwrap();
    ctx.set_var("PATH", &bin.to_string_lossy());
}

#[test]
fn antigravity_usage_asks_the_cli_when_the_app_is_closed() {
    use aiom::usage::{self, AccountUsage};
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = Ctx::for_test(dir.path(), true);
    let answer = json!({"status": "SUCCESS", "command": {"name": "usage", "data": {"groups": [
        {"name": "Gemini Models", "buckets": [
            {"window": "weekly", "remaining_fraction": 0.84, "reset_time": "2026-12-08T07:23:07Z"},
            {"window": "5h", "remaining_fraction": 0.89, "reset_time": "2026-12-03T06:09:48Z"}
        ]},
        {"name": "Claude and GPT models", "buckets": [
            {"window": "5h", "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z"}
        ]}
    ]}}});
    fake_agy(dir.path(), &mut ctx, &answer.to_string());
    let agy = get(&ctx, "antigravity");
    agy_login(&ctx, "alice");
    ops::adopt(&ctx, &agy).unwrap().unwrap();
    agy_login(&ctx, "bob");
    ops::adopt(&ctx, &agy).unwrap().unwrap();

    let reports = usage::accounts(&ctx, &agy).unwrap().unwrap();
    let by = |n: &str| reports.iter().find(|r| r.name == n).unwrap().usage.clone();
    let AccountUsage::Ok { usage } = by("bob") else { panic!("{:?}", by("bob")) };
    let shown: Vec<(u64, u64, bool)> = usage
        .windows
        .iter()
        .map(|w| (w.minutes, w.used_percent.round() as u64, w.resets_at.is_some()))
        .collect();
    assert_eq!(shown, [(300, 11, true), (10_080, 16, true), (300, 0, false)]);
    assert_eq!(by("alice"), AccountUsage::Unavailable { reason: usage::ANTIGRAVITY_NOT_LIVE.into() });

    // Output that is not the expected JSON is an error, not "no limits".
    fake_agy(dir.path(), &mut ctx, "Please sign in");
    let reports = usage::accounts(&ctx, &agy).unwrap().unwrap();
    let bob = reports.iter().find(|r| r.name == "bob").unwrap();
    assert!(matches!(bob.usage, AccountUsage::Failed { .. }), "{bob:?}");
}

#[test]
fn antigravity_switch_reports_an_open_cli() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = Ctx::for_test(dir.path(), true);
    let agy = get(&ctx, "antigravity");
    agy_login(&ctx, "alice");
    ops::adopt(&ctx, &agy).unwrap().unwrap();
    agy_login(&ctx, "bob");
    ops::adopt(&ctx, &agy).unwrap().unwrap();
    assert_eq!(ops::switch(&ctx, &agy, "alice", false).unwrap().open_cli, None);

    let apps = FakeApps::default();
    apps.cli_pids.borrow_mut().push(4242);
    ctx.apps = Box::new(apps);
    assert_eq!(ops::switch(&ctx, &agy, "bob", false).unwrap().open_cli.as_deref(), Some("agy"));
    assert_eq!(agy_live(&ctx), "bob");
}

#[test]
fn antigravity_usage_falls_back_to_model_quotas_without_a_summary() {
    use aiom::usage::{self, AccountUsage};
    let dir = tempfile::tempdir().unwrap();
    let ctx = Ctx::for_test(dir.path(), true);
    let agy = get(&ctx, "antigravity");
    agy_login(&ctx, "alice");
    ops::adopt(&ctx, &agy).unwrap().unwrap();
    let (port, server) = agy_local_server(agy_status("alice@gmail.com"), None);
    write(
        &dir.path().join(format!(".gemini/antigravity/daemon/hub_{port}.json")),
        &json!({"httpPort": port, "csrfToken": "csrf-2"}),
    );
    let reports = usage::accounts(&ctx, &agy).unwrap().unwrap();
    let AccountUsage::Ok { usage } = &reports[0].usage else { panic!("{:?}", reports[0]) };
    server.join().unwrap();
    assert_eq!(usage.windows.len(), 2, "models sharing a quota become one window");
    assert_eq!(usage.windows[0].scope.as_deref(), Some("Gemini · Orchestrator"));
    assert_eq!(usage.windows[0].used_percent.round(), 25.0);
    assert_eq!(usage.windows[1].scope.as_deref(), Some("Claude · GPT-OSS"));
}

// ---- Codex: refreshing expired saved logins ----------------------------------

fn fake_jwt(exp: u64) -> String {
    let b64url = |v: &Value| b64(v.to_string().as_bytes()).replace('+', "-").replace('/', "_").trim_end_matches('=').to_string();
    format!("{}.{}.sig", b64url(&json!({"alg": "none"})), b64url(&json!({"exp": exp, "email": "x@x.io"})))
}

/// Answers each request by path (the first route whose key the path
/// contains, or a "bearer <token>" key matching its token) and records
/// "<path> <body>".
fn routes_server(requests: usize, routes: Vec<(&'static str, &'static str, Value)>) -> (String, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for stream in listener.incoming().take(requests) {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut path, mut len, mut bearer) = (String::new(), 0usize, String::new());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some((_, rest)) = line.split_once(' ').filter(|_| path.is_empty()) {
                    path = rest.split(' ').next().unwrap_or_default().to_string();
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                    len = v.trim().parse().unwrap_or(0);
                }
                if line.to_ascii_lowercase().starts_with("authorization: bearer ") {
                    bearer = format!("bearer {}", line["authorization: bearer ".len()..].trim());
                }
            }
            let mut body = vec![0u8; len];
            reader.read_exact(&mut body).unwrap();
            let (status, answer) = routes
                .iter()
                .find(|(key, _, _)| if key.starts_with("bearer ") { bearer == *key } else { path.contains(key) })
                .map(|(_, status, json)| (*status, json.to_string()))
                .unwrap_or(("404 Not Found", "{}".into()));
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            )
            .unwrap();
            seen.push(format!("{path} {}", String::from_utf8_lossy(&body)));
        }
        seen
    });
    (url, handle)
}

fn codex_auth_with(home: &Path, email: &str, access: &str, refresh: &str) {
    write(
        &codex_auth(home),
        &json!({"email": email, "tokens": {"access_token": access, "refresh_token": refresh, "account_id": "acct"}}),
    );
}

#[test]
fn codex_usage_refreshes_an_expired_saved_login() {
    use aiom::usage::{self, AccountUsage};
    let (dir, mut ctx) = setup(false);
    let home = dir.path();
    let codex = get(&ctx, "codex");
    let far = aiom::util::now_secs() + 3600;
    codex_auth_with(home, "old@x.io", &fake_jwt(1_000), "rt-old");
    ops::save(&ctx, &codex, "old", false, None).unwrap();
    codex_auth_with(home, "live@x.io", &fake_jwt(far), "rt-live");
    ops::save(&ctx, &codex, "live", false, None).unwrap();

    let fresh = fake_jwt(far + 1);
    let fresh_static: &'static str = Box::leak(fresh.clone().into_boxed_str());
    let (url, server) = routes_server(
        3,
        vec![
            ("/oauth/token", "200 OK", json!({"access_token": fresh_static, "refresh_token": "rt-new", "id_token": "id-new"})),
            ("/wham/usage", "200 OK", json!({"plan_type": "plus", "rate_limit": {"primary_window": {"used_percent": 30, "limit_window_seconds": 18000}}})),
        ],
    );
    ctx.set_var("AIOM_CODEX_TOKEN_URL", &format!("{url}/oauth/token"));
    ctx.set_var("AIOM_CODEX_USAGE_URL", &format!("{url}/backend-api/wham/usage"));

    let reports = usage::accounts(&ctx, &codex).unwrap().unwrap();
    let by = |n: &str| reports.iter().find(|r| r.name == n).unwrap().usage.clone();
    let AccountUsage::Ok { usage } = by("old") else { panic!("{:?}", by("old")) };
    assert_eq!(usage.windows[0].used_percent, 30.0);
    assert!(matches!(by("live"), AccountUsage::Ok { .. }));
    let seen = server.join().unwrap();
    let refresh = seen.iter().find(|s| s.starts_with("/oauth/token")).unwrap();
    let body: Value = serde_json::from_str(refresh.split_once(' ').unwrap().1).unwrap();
    assert_eq!(body["grant_type"], "refresh_token");
    assert_eq!(body["refresh_token"], "rt-old");
    assert_eq!(body["client_id"], "app_EMoamEEZ73f0CkXaXp7hrann");
    assert_eq!(seen.iter().filter(|s| s.starts_with("/oauth/token")).count(), 1, "the live login is left to Codex");

    // The new tokens are kept in the saved account; the live login is untouched.
    let saved = read(&home.join(".aiom/profiles/codex/old/auth.json"));
    assert_eq!(saved["tokens"]["refresh_token"], "rt-new");
    assert_eq!(saved["tokens"]["access_token"], fresh);
    assert_eq!(saved["tokens"]["id_token"], "id-new");
    assert_eq!(saved["tokens"]["account_id"], "acct");
    assert!(saved["last_refresh"].as_str().unwrap().ends_with('Z'));
    assert_eq!(read(&codex_auth(home))["tokens"]["refresh_token"], "rt-live");
}

#[test]
fn codex_usage_asks_for_a_new_sign_in_when_refresh_is_refused() {
    use aiom::usage::{self, AccountUsage};
    let (dir, mut ctx) = setup(false);
    let home = dir.path();
    let codex = get(&ctx, "codex");
    codex_auth_with(home, "old@x.io", &fake_jwt(1_000), "rt-old");
    ops::save(&ctx, &codex, "old", false, None).unwrap();
    // Another account is live, so "old" is only a saved login.
    codex_auth_with(home, "live@x.io", &fake_jwt(1_000), "rt-live");
    ops::save(&ctx, &codex, "live", false, None).unwrap();
    let before = fs::read(home.join(".aiom/profiles/codex/old/auth.json")).unwrap();

    let (url, server) = routes_server(1, vec![("/oauth/token", "400 Bad Request", json!({"error": "invalid_grant"}))]);
    ctx.set_var("AIOM_CODEX_TOKEN_URL", &format!("{url}/oauth/token"));
    let reports = usage::accounts(&ctx, &codex).unwrap().unwrap();
    let by = |n: &str| reports.iter().find(|r| r.name == n).unwrap().usage.clone();
    assert_eq!(
        by("old"),
        AccountUsage::Unavailable { reason: format!("{} (invalid_grant)", usage::CODEX_RELOGIN) }
    );
    // The live login has expired too, but Codex refreshes that one itself.
    assert_eq!(by("live"), AccountUsage::Expired);
    server.join().unwrap();
    assert_eq!(fs::read(home.join(".aiom/profiles/codex/old/auth.json")).unwrap(), before, "unchanged");
}

#[test]
fn codex_usage_refreshes_a_saved_login_the_service_refused() {
    use aiom::usage::{self, AccountUsage};
    let (dir, mut ctx) = setup(false);
    let home = dir.path();
    let codex = get(&ctx, "codex");
    let far = aiom::util::now_secs() + 3600;
    // Not expired by its own clock, but revoked: the service answers 401.
    let revoked: &'static str = Box::leak(fake_jwt(far).into_boxed_str());
    codex_auth_with(home, "old@x.io", revoked, "rt-old");
    ops::save(&ctx, &codex, "old", false, None).unwrap();
    // The live login is refused too, but Codex refreshes that one itself.
    let live_refused: &'static str = Box::leak(format!("{}x", fake_jwt(far)).into_boxed_str());
    codex_auth_with(home, "live@x.io", live_refused, "rt-live");
    ops::save(&ctx, &codex, "live", false, None).unwrap();

    let fresh: &'static str = Box::leak(fake_jwt(far + 1).into_boxed_str());
    let refused_key: &'static str = Box::leak(format!("bearer {revoked}").into_boxed_str());
    let live_key: &'static str = Box::leak(format!("bearer {live_refused}").into_boxed_str());
    let (url, server) = routes_server(
        4,
        vec![
            (refused_key, "401 Unauthorized", json!({"error": "revoked"})),
            (live_key, "401 Unauthorized", json!({"error": "revoked"})),
            ("/oauth/token", "200 OK", json!({"access_token": fresh, "refresh_token": "rt-new"})),
            ("/wham/usage", "200 OK", json!({"plan_type": "plus", "rate_limit": {"primary_window": {"used_percent": 12, "limit_window_seconds": 18000}}})),
        ],
    );
    ctx.set_var("AIOM_CODEX_TOKEN_URL", &format!("{url}/oauth/token"));
    ctx.set_var("AIOM_CODEX_USAGE_URL", &format!("{url}/backend-api/wham/usage"));

    let reports = usage::accounts(&ctx, &codex).unwrap().unwrap();
    let by = |n: &str| reports.iter().find(|r| r.name == n).unwrap().usage.clone();
    let AccountUsage::Ok { usage } = by("old") else { panic!("{:?}", by("old")) };
    assert_eq!(usage.windows[0].used_percent, 12.0);
    assert_eq!(by("live"), AccountUsage::Expired);
    let seen = server.join().unwrap();
    assert_eq!(seen.iter().filter(|s| s.starts_with("/oauth/token")).count(), 1);
    let saved = read(&home.join(".aiom/profiles/codex/old/auth.json"));
    assert_eq!(saved["tokens"]["refresh_token"], "rt-new");
    assert_eq!(read(&codex_auth(home))["tokens"]["refresh_token"], "rt-live");
}

// ---- Claude Code: refreshing expired saved logins ----------------------------

fn claude_login(home: &Path, email: &str, access: &str, refresh: &str, expires_ms: u64) {
    write(
        &home.join(".claude/.credentials.json"),
        &json!({"claudeAiOauth": {"accessToken": access, "refreshToken": refresh, "expiresAt": expires_ms,
            "scopes": ["user:inference", "user:profile"], "subscriptionType": "pro"}}),
    );
    write(&home.join(".claude.json"), &json!({"oauthAccount": {"emailAddress": email}}));
}

#[test]
fn claude_code_usage_refreshes_an_expired_saved_login() {
    use aiom::usage::{self, AccountUsage};
    let (dir, mut ctx) = setup(false);
    let home = dir.path();
    let claude = get(&ctx, "claude");
    let far = (aiom::util::now_secs() + 3600) * 1000;
    claude_login(home, "old@x.io", "at-old", "rt-old", 1_000);
    ops::save(&ctx, &claude, "old", false, None).unwrap();
    claude_login(home, "live@x.io", "at-live", "rt-live", far);
    ops::save(&ctx, &claude, "live", false, None).unwrap();

    let (url, server) = routes_server(
        3,
        vec![
            ("/v1/oauth/token", "200 OK", json!({"access_token": "at-new", "refresh_token": "rt-new", "expires_in": 28800, "scope": "user:inference user:profile"})),
            ("/api/oauth/usage", "200 OK", json!({"five_hour": {"utilization": 40.0, "resets_at": "2026-12-01T00:00:00Z"}})),
        ],
    );
    ctx.set_var("AIOM_CLAUDE_TOKEN_URL", &format!("{url}/v1/oauth/token"));
    ctx.set_var("AIOM_CLAUDE_USAGE_URL", &format!("{url}/api/oauth/usage"));

    let reports = usage::accounts(&ctx, &claude).unwrap().unwrap();
    let by = |n: &str| reports.iter().find(|r| r.name == n).unwrap().usage.clone();
    let AccountUsage::Ok { usage } = by("old") else { panic!("{:?}", by("old")) };
    assert_eq!(usage.windows[0].used_percent, 40.0);
    assert!(matches!(by("live"), AccountUsage::Ok { .. }));
    let seen = server.join().unwrap();
    let refreshes: Vec<&String> = seen.iter().filter(|s| s.starts_with("/v1/oauth/token")).collect();
    assert_eq!(refreshes.len(), 1, "the live login is left to Claude Code");
    let body: Value = serde_json::from_str(refreshes[0].split_once(' ').unwrap().1).unwrap();
    assert_eq!(body["grant_type"], "refresh_token");
    assert_eq!(body["refresh_token"], "rt-old");
    assert_eq!(body["client_id"], "9d1c250a-e61b-44d9-88ed-5944d1962f5e");
    assert_eq!(body["scope"], "user:inference user:profile");

    let saved = read(&home.join(".aiom/profiles/claude/old/credentials.json"));
    assert_eq!(saved["claudeAiOauth"]["accessToken"], "at-new");
    assert_eq!(saved["claudeAiOauth"]["refreshToken"], "rt-new");
    assert!(saved["claudeAiOauth"]["expiresAt"].as_u64().unwrap() > aiom::util::now_secs() * 1000);
    assert_eq!(saved["claudeAiOauth"]["subscriptionType"], "pro");
    assert_eq!(read(&home.join(".claude/.credentials.json"))["claudeAiOauth"]["refreshToken"], "rt-live");
}

#[test]
fn claude_code_usage_asks_for_a_new_sign_in_when_refresh_is_refused() {
    use aiom::usage::{self, AccountUsage};
    let (dir, mut ctx) = setup(false);
    let home = dir.path();
    let claude = get(&ctx, "claude");
    claude_login(home, "old@x.io", "at-old", "rt-old", 1_000);
    ops::save(&ctx, &claude, "old", false, None).unwrap();
    claude_login(home, "live@x.io", "at-live", "rt-live", (aiom::util::now_secs() + 3600) * 1000);
    ops::save(&ctx, &claude, "live", false, None).unwrap();
    let before = fs::read(home.join(".aiom/profiles/claude/old/credentials.json")).unwrap();

    let (url, server) = routes_server(
        2,
        vec![
            ("/v1/oauth/token", "400 Bad Request", json!({"error": "invalid_grant", "error_description": "Refresh token not found or invalid"})),
            ("/api/oauth/usage", "200 OK", json!({"five_hour": {"utilization": 1.0}})),
        ],
    );
    ctx.set_var("AIOM_CLAUDE_TOKEN_URL", &format!("{url}/v1/oauth/token"));
    ctx.set_var("AIOM_CLAUDE_USAGE_URL", &format!("{url}/api/oauth/usage"));
    let reports = usage::accounts(&ctx, &claude).unwrap().unwrap();
    let old = reports.iter().find(|r| r.name == "old").unwrap();
    assert_eq!(old.usage, AccountUsage::Unavailable { reason: format!("{} (invalid_grant)", usage::RELOGIN) });
    server.join().unwrap();
    assert_eq!(fs::read(home.join(".aiom/profiles/claude/old/credentials.json")).unwrap(), before);
}

// ---- Claude Code: identity from the credentials -----------------------------

fn claude_creds(home: &Path, uuid: &str, access: &str) {
    write(
        &home.join(".claude/.credentials.json"),
        &json!({"claudeAiOauth": {"accessToken": access, "refreshToken": "r", "expiresAt": (aiom::util::now_secs() + 3600) * 1000,
            "scopes": ["user:inference", "user:profile"], "accountUuid": uuid}}),
    );
}

fn claude_state(home: &Path, uuid: &str, email: &str) {
    write(&home.join(".claude.json"), &json!({"oauthAccount": {"accountUuid": uuid, "emailAddress": email}, "numStartups": 3}));
}

#[test]
fn claude_code_is_told_apart_by_its_credentials_not_a_stale_claude_json() {
    let (dir, ctx) = setup(false);
    let home = dir.path();
    let claude = get(&ctx, "claude");
    claude_creds(home, "uuid-a", "at-a");
    claude_state(home, "uuid-a", "a@x.io");
    assert_eq!(claude.live_identity(&ctx).as_deref(), Some("uuid-a"));
    assert_eq!(claude.live_label(&ctx).as_deref(), Some("a@x.io"));
    let a = ops::adopt(&ctx, &claude).unwrap().unwrap();
    assert_eq!(a.name, "a");

    // Claude Code signs in as b; .claude.json has not caught up yet.
    claude_creds(home, "uuid-b", "at-b");
    assert_eq!(claude.live_identity(&ctx).as_deref(), Some("uuid-b"));
    assert_eq!(claude.live_label(&ctx), None, "a's email is not b's");
    let b = ops::adopt(&ctx, &claude).unwrap().unwrap();
    assert!(b.created, "a new account, not an update of a");
    assert_ne!(b.name, "a");
    let saved_a = read(&home.join(".aiom/profiles/claude/a/credentials.json"));
    assert_eq!(saved_a["claudeAiOauth"]["accessToken"], "at-a", "a keeps its own login");
}

#[test]
fn claude_code_accounts_recorded_wrongly_are_corrected_from_their_snapshot() {
    let (dir, ctx) = setup(false);
    let home = dir.path();
    let claude = get(&ctx, "claude");
    // Saved by an older aiom: credentials of uuid-b, .claude.json of a.
    claude_creds(home, "uuid-b", "at-b");
    claude_state(home, "uuid-a", "a@x.io");
    ops::save(&ctx, &claude, "mixed", false, None).unwrap();
    let mut meta = store::load_meta(&ctx, "claude", "mixed").unwrap().unwrap();
    meta.identity = Some("a@x.io".into());
    meta.label = None;
    store::save_meta(&ctx, &meta).unwrap();

    assert!(ops::reidentify(&ctx, &claude, "mixed").unwrap());
    let meta = store::load_meta(&ctx, "claude", "mixed").unwrap().unwrap();
    assert_eq!(meta.identity.as_deref(), Some("uuid-b"));
    assert_eq!(meta.label, None, "the saved email belongs to another account");
    assert!(!ops::reidentify(&ctx, &claude, "mixed").unwrap(), "nothing more to fix");

    // A consistent snapshot keeps its email.
    claude_creds(home, "uuid-c", "at-c");
    claude_state(home, "uuid-c", "c@x.io");
    ops::save(&ctx, &claude, "c", false, None).unwrap();
    let mut meta = store::load_meta(&ctx, "claude", "c").unwrap().unwrap();
    meta.identity = Some("c@x.io".into());
    meta.label = None;
    store::save_meta(&ctx, &meta).unwrap();
    assert!(ops::reidentify(&ctx, &claude, "c").unwrap());
    let meta = store::load_meta(&ctx, "claude", "c").unwrap().unwrap();
    assert_eq!(meta.identity.as_deref(), Some("uuid-c"));
    assert_eq!(meta.label.as_deref(), Some("c@x.io"));
}

#[test]
fn claude_code_keeps_oauth_account_only_when_it_is_about_that_login() {
    let (dir, ctx) = setup(false);
    let home = dir.path();
    let claude = get(&ctx, "claude");
    let state = || read(&home.join(".claude.json"));

    // a: credentials and oauthAccount agree.
    claude_creds(home, "uuid-a", "at-a");
    claude_state(home, "uuid-a", "a@x.io");
    ops::save(&ctx, &claude, "a", false, None).unwrap();
    let a = store::load_meta(&ctx, "claude", "a").unwrap().unwrap();
    assert!(a.artifacts.contains(&"claude.json-account".to_string()));

    // b: the credentials are b's, but oauthAccount still names a (another
    // Claude Code wrote it): b is saved without it.
    claude_creds(home, "uuid-b", "at-b");
    let b = ops::save(&ctx, &claude, "b", false, None).unwrap();
    assert!(!b.artifacts.contains(&"claude.json-account".to_string()));
    assert!(!home.join(".aiom/profiles/claude/b/claude.json-account").exists());

    // Desktop's Claude Code writes its own account meanwhile.
    claude_state(home, "uuid-d", "d@x.io");
    ops::switch(&ctx, &claude, "a", false).unwrap();
    assert_eq!(state()["oauthAccount"]["accountUuid"], "uuid-a", "a's own oauthAccount comes back");
    assert_eq!(state()["numStartups"], 3, "the rest of .claude.json is left alone");

    claude_state(home, "uuid-d", "d@x.io");
    ops::switch(&ctx, &claude, "b", false).unwrap();
    assert_eq!(read(&home.join(".claude/.credentials.json"))["claudeAiOauth"]["accessToken"], "at-b");
    assert_eq!(state()["oauthAccount"]["accountUuid"], "uuid-d", "b has none of its own: left as it was");

    // Backups keep everything, to be put back exactly.
    let backups = fs::read_dir(home.join(".aiom/backups/claude")).unwrap().count();
    assert!(backups >= 2);
    let any_with_state = fs::read_dir(home.join(".aiom/backups/claude"))
        .unwrap()
        .any(|e| e.unwrap().path().join("claude.json-account").exists());
    assert!(any_with_state);
}

#[test]
fn claude_code_snapshots_holding_another_accounts_oauth_account_are_cleaned() {
    let (dir, ctx) = setup(false);
    let home = dir.path();
    let claude = get(&ctx, "claude");
    claude_creds(home, "uuid-b", "at-b");
    claude_state(home, "uuid-b", "b@x.io");
    ops::save(&ctx, &claude, "b", false, None).unwrap();
    // As an older aiom saved it: another account's oauthAccount.
    write(
        &home.join(".aiom/profiles/claude/b/claude.json-account"),
        &json!({"oauthAccount": {"accountUuid": "uuid-a", "emailAddress": "a@x.io"}}),
    );
    assert!(ops::drop_foreign(&ctx, &claude, "b").unwrap());
    let meta = store::load_meta(&ctx, "claude", "b").unwrap().unwrap();
    assert!(!meta.artifacts.contains(&"claude.json-account".to_string()));
    assert!(!home.join(".aiom/profiles/claude/b/claude.json-account").exists());
    assert!(!ops::drop_foreign(&ctx, &claude, "b").unwrap(), "nothing more to drop");
}
