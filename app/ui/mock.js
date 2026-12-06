// Demo backend used only when the page is opened in an ordinary browser
// (no Tauri). It imitates the Rust commands with made-up data so the
// interface can be tried without touching any real login.

(() => {
  const now = Math.floor(Date.now() / 1000);
  const account = (name, identity, note, age, active = false) => ({
    name, identity, note, updated_at: now - age, active,
  });

  const providers = [
    {
      id: 'claude', name: 'Claude Code', builtin: true, cli: 'claude', cli_installed: true,
      logged_in: true, live_identity: 'me@home.example', active: 'personal', matches_active: true,
      accounts: [
        account('personal', 'me@home.example', null, 3600, true),
        account('work', 'dev@corp.example', '公司帳號', 86400 * 2),
      ],
      artifacts: [
        { location: 'keychain: Claude Code-credentials (demo)', primary: true, present: true },
        { location: '~/.claude/.credentials.json', primary: true, present: false },
        { location: '~/.claude.json [oauthAccount]', primary: false, present: true },
      ],
      login_command: 'claude auth login',
      install: 'npm install -g @anthropic-ai/claude-code', has_backup: true,
    },
    {
      id: 'claude-desktop', name: 'Claude Desktop', builtin: true, cli: null, cli_installed: true,
      app: 'Claude', app_login: true, app_installed: true, app_running: true, usage: true,
      logged_in: true, live_identity: '7d1c2b9e-5a4f-4c3d-9e8b-1f2a3b4c5d6e', active: 'main', matches_active: true,
      accounts: [
        account('main', '7d1c2b9e-5a4f-4c3d-9e8b-1f2a3b4c5d6e', '個人', 7200, true),
        account('team', '7c1d2e3f-1111-4aaa-9bbb-222233334444', '團隊方案', 86400 * 3),
      ],
      artifacts: [
        { location: '~/Library/Application Support/Claude/config.json [oauth:tokenCacheV2, oauth:tokenCache]', primary: true, present: true },
        { location: '~/Library/Application Support/Claude/Cookies', primary: false, present: true },
        { location: '~/Library/Application Support/Claude/Local Storage/', primary: false, present: true },
      ],
      login_command: null,
      install: null, has_backup: true,
    },
    {
      id: 'codex', name: 'Codex', builtin: true, cli: 'codex', cli_installed: true,
      app: 'ChatGPT', app_login: false, app_installed: true, app_running: true, usage: true,
      logged_in: true, live_identity: 'someone@new.example', active: null, matches_active: false,
      accounts: [
        account('personal', 'me@home.example', null, 86400),
        account('work', 'dev@corp.example', '公司帳號', 3600 * 5),
        account('old', 'old@home.example', null, 86400 * 20),
      ],
      artifacts: [{ location: '~/.codex/auth.json', primary: true, present: true }],
      login_command: 'codex login',
      install: 'npm install -g @openai/codex', has_backup: false,
    },
    {
      id: 'antigravity', name: 'Antigravity', builtin: true, cli: null, cli_installed: true,
      app: 'Antigravity', app_login: true, app_installed: true, app_running: false, usage: false,
      shared_cli: 'agy', shared_cli_installed: true, shared_cli_running: true,
      logged_in: true, live_identity: 'stranger@other.example', active: 'main', matches_active: false,
      accounts: [
        account('main', 'me@home.example', null, 86400 * 5, true),
        account('second', 'second@home.example', null, 86400 * 2),
      ],
      artifacts: [
        { location: 'keychain: gemini (antigravity)', primary: true, present: true },
        { location: '~/Library/Application Support/Antigravity/credential-user-scope', primary: false, present: true },
      ],
      login_command: null,
      install: null, has_backup: true,
    },
    {
      id: 'grok', name: 'Grok CLI', builtin: true, cli: 'grok', cli_installed: false,
      logged_in: false, live_identity: null, active: null, matches_active: false,
      accounts: [],
      artifacts: [{ location: '~/.grok/auth.json', primary: true, present: false }],
      login_command: 'grok login',
      install: null, has_backup: false,
    },
    {
      id: 'opencode', name: 'OpenCode', builtin: true, cli: 'opencode', cli_installed: true,
      logged_in: false, live_identity: null, active: null, matches_active: false,
      accounts: [account('max', null, 'Claude Max', 86400), account('api', null, 'API key', 86400 * 9)],
      artifacts: [{ location: '~/.local/share/opencode/auth.json', primary: true, present: false }],
      login_command: 'opencode auth login',
      install: 'npm install -g opencode-ai', has_backup: true,
    },
  ];

  const find = (id) => providers.find((p) => p.id === id);
  const done = (message, warnings = []) => ({ message, warnings });

  function activate(p, name) {
    const target = p.accounts.find((a) => a.name === name);
    if (!target) throw `${p.name} has no account named '${name}'`;
    p.accounts.forEach((a) => { a.active = a === target; });
    p.active = name;
    p.logged_in = true;
    p.matches_active = true;
    p.live_identity = target.identity;
    return done(`${p.name} 已切換到「${name}」。請重新啟動執行中的 ${p.name}。`);
  }

  const commands = {
    // The real backend saves unsaved logins automatically; the demo keeps one
    // unsaved so that state can be seen.
    overview: () => ({ providers: JSON.parse(JSON.stringify(providers)), notices: [], warnings: [] }),

    ui_ready: () => null,

    running_state({ provider }) {
      const p = find(provider);
      return { app_running: Boolean(p.app_running), shared_cli_running: Boolean(p.shared_cli_running) };
    },

    save_login({ provider, name, note }) {
      const p = find(provider);
      p.accounts = p.accounts.filter((a) => a.name !== name);
      p.accounts.push(account(name, p.live_identity, note, 0));
      p.accounts.sort((a, b) => a.name.localeCompare(b.name));
      activate(p, name);
      return done(`已將目前的 ${p.name} 登入儲存為「${name}」`);
    },

    switch_account: ({ provider, name }) => activate(find(provider), name),

    next_account({ provider }) {
      const p = find(provider);
      const index = p.accounts.findIndex((a) => a.active);
      return activate(p, p.accounts[(index + 1) % p.accounts.length].name);
    },

    sync_account({ provider }) {
      const p = find(provider);
      if (!p.matches_active) throw `the live ${p.name} login is ${p.live_identity} but the active account is someone else`;
      return done(`已用目前的登入更新 ${p.name} 帳號「${p.active}」的存檔`);
    },

    rename_account({ provider, from, to }) {
      const p = find(provider);
      p.accounts.find((a) => a.name === from).name = to;
      if (p.active === from) p.active = to;
      return done(`已將 ${p.name} 帳號「${from}」改名為「${to}」`);
    },

    remove_account({ provider, name }) {
      const p = find(provider);
      p.accounts = p.accounts.filter((a) => a.name !== name);
      if (p.active === name) { p.active = null; p.matches_active = false; }
      return done(`已刪除 ${p.name} 帳號「${name}」的存檔`);
    },

    restore_login({ provider }) {
      const p = find(provider);
      p.accounts.forEach((a) => { a.active = false; });
      p.active = null;
      p.matches_active = false;
      return done(`已還原 ${p.name} 上一次切換前的登入。`);
    },

    account_usage({ provider }) {
      const p = find(provider);
      if (!p.usage) return null;
      const hour = 3600;
      const demo = [
        [{ minutes: 300, used_percent: 12, resets_at: now + 3 * hour }, { minutes: 10080, used_percent: 41, resets_at: now + 3 * 86400 }],
        [{ minutes: 300, used_percent: 0, resets_at: now + 5 * hour }, { minutes: 10080, used_percent: 100, resets_at: now + 20 * hour }],
      ];
      if (provider === 'claude-desktop') {
        return p.accounts.map((a, i) => ({
          name: a.name, active: a.active, state: 'ok',
          usage: {
            plan: i ? 'max' : 'pro', limit_reached: false,
            // Free resets as Claude Desktop last showed them (one stale).
            reset_vouchers: { available: 1, usable_now: 1, expires: [now + 5 * 86400], as_of: now - (i ? 14 * 86400 : 1800) },
            windows: [
              { minutes: 300, used_percent: 52, resets_at: now + 2 * hour },
              { minutes: 10080, used_percent: 36, resets_at: now + 45 * 60 },
              ...(i ? [{ minutes: 10080, used_percent: 8, resets_at: now + 4 * 86400, scope: 'Sonnet' }] : []),
            ],
          },
        }));
      }
      return p.accounts.map((a, i) => (i === 2
        ? { name: a.name, active: a.active, state: 'expired' }
        : {
          name: a.name, active: a.active, state: 'ok',
          usage: {
            plan: 'plus', windows: demo[i % 2], limit_reached: demo[i % 2][1].used_percent >= 100,
            reset_vouchers: {
              available: i + 1,
              usable_now: demo[i % 2][1].used_percent >= 100 ? 1 : 0,
              expires: Array.from({ length: i + 1 }, (_, k) => now + (8 + k * 11) * 86400),
            },
          },
        }));
    },

    start_login({ provider, name }) {
      const p = find(provider);
      p.live_identity = `${name}@demo.example`;
      p.accounts.push(account(name, p.live_identity, null, 0));
      p.accounts.sort((a, b) => a.name.localeCompare(b.name));
      activate(p, name);
      return done(`（示範模式）已模擬 ${p.name} 的登入並存成「${name}」。`);
    },
  };

  window.aiomMock = (command, args = {}) => new Promise((resolve, reject) => {
    setTimeout(() => {
      try {
        resolve(commands[command](args));
      } catch (error) {
        reject(error);
      }
    }, 120);
  });
})();
