# muse-http-bridge

Use your Muse subscription inside **[smelt](https://github.com/leonardcser/smelt)** and **[fx](https://github.com/vercel-labs/fx)** over native
HTTP. No `muse serve` process, no second agent loop: each client keeps
its own tool loop and talks to the Meta Responses API through one small
Rust binary.

## How it works

1. `muse-http-bridge login` does a one-time device sign-in and stores
   an identity token (`~/.config/muse-api/identity.json`, 0600).
2. The binary mints ~24h Model API keys from that login
   (`~/.config/model-api-key`, 0600) and refreshes them on its own.
3. `muse-http-bridge proxy` listens on `127.0.0.1:48174`. Subscription
   keys only work on the Responses API, and only when tool names do not
   collide with Muse builtin names — so the proxy renames tool
   names on the way out (`bash` → `execute_command`, …), restores them
   on the way back, drops reasoning items, and injects the minted key.
   Clients need no API key in their environment.

## Install

```sh
cargo build --release
install -m755 target/release/muse-http-bridge ~/.local/bin/

muse-http-bridge login    # browser approval, once
muse-http-bridge doctor   # identity / key / proxy summary, no secrets
```

Run the proxy, for example as a systemd user service:

```ini
[Service]
ExecStart=%h/.local/bin/muse-http-bridge proxy
Restart=on-failure
```

## [Smelt](https://github.com/leonardcser/smelt)

Create `~/.config/smelt/lua/muse-api.lua` with this content:

```lua
-- muse-api: use a Muse subscription in smelt over native HTTP.
--
-- The subscription key only works on the Responses API, and only when
-- tool names do not collide with Muse builtin names. A small local
-- alias proxy (127.0.0.1:48174) renames the tools and injects a freshly
-- minted key, so smelt keeps its own native tool loop.
--
-- The proxy and the mint helper are the Rust binary
-- ~/.local/bin/muse-http-bridge (subcommands: proxy, mint, login,
local HOME = smelt.os.getenv("HOME") or ""
local PROXY_BASE = "http://127.0.0.1:48174/v1"
local HEALTH_URL = "http://127.0.0.1:48174/healthz"
local MINT_CMD = HOME .. "/.local/bin/muse-http-bridge"
local IDENTITY_FILE = HOME .. "/.config/muse-api/identity.json"
local KEY_META_FILE = HOME .. "/.config/muse-api/key-meta.json"
local SOURCE = "muse-api"

-- No api_key_env on purpose: the proxy injects the minted key itself,
-- so smelt never needs MODEL_API_KEY in its environment.
-- Every Muse model takes the same reasoning levels. "off" is left
-- out on purpose: the Responses API rejects reasoning_effort "none".
local function model(name)
  return {
    name = name,
    supports_reasoning = true,
    supported_reasoning_efforts =
      { "minimal", "low", "medium", "high", "xhigh", "max" },
    default_reasoning_effort = "medium",
    context_window = 1007997,
    max_tokens = 128000,
  }
end

smelt.provider.register("muse-api", {
  type = "openai",
  api_base = PROXY_BASE,
  models = {
    model("muse-wonder-1.0"),
    model("muse-wonder-full-1.0"),
    model("muse-ember-1.1"),
    model("muse-ember-1.0"),
    model("muse-spark-1.3"),
    model("muse-spark-1.2"),
  },
})

local function file_exists(path)
  return smelt.fs.stat(path) ~= nil
end

local function proxy_ok()
  local resp = smelt.http.get(HEALTH_URL, { timeout_ms = 2000 })
  return resp ~= nil and resp.status == 200
end

-- Human-readable key expiry from key-meta.json; never reads the key itself.
local function key_expiry()
  local text = smelt.fs.read(KEY_META_FILE)
  if not text then return nil end
  local meta = smelt.json.decode(text)
  if type(meta) ~= "table" or type(meta.expires_at) ~= "number" then
    return nil
  end
  return os.date("%Y-%m-%d %H:%M", meta.expires_at)
end

local function doctor_lines()
  local lines = {}
  if file_exists(IDENTITY_FILE) then
    lines[#lines + 1] = "identity: present"
  else
    lines[#lines + 1] = "identity: MISSING - run first: muse-http-bridge login"
  end
  local expiry = key_expiry()
  if expiry then
    lines[#lines + 1] = "key: valid until " .. expiry
  else
    lines[#lines + 1] = "key: no metadata - mint one with /muse-mint"
  end
  if file_exists(MINT_CMD) then
    lines[#lines + 1] = "mint tool: present"
  else
    lines[#lines + 1] = "mint tool: MISSING (" .. MINT_CMD .. ")"
  end
  lines[#lines + 1] = "client key: not needed (the proxy injects it)"
  if proxy_ok() then
    lines[#lines + 1] = "proxy: running (127.0.0.1:48174)"
  else
    lines[#lines + 1] =
      "proxy: NO RESPONSE - systemctl --user start fx-muse-proxy"
  end
  return lines
end

smelt.cmd.register("muse-doctor", function()
  smelt.spawn(function()
    smelt.notify.info(table.concat(doctor_lines(), "\n"), SOURCE)
  end)
end, { desc = "muse-api: identity, key and proxy status (prints no secrets)" })

local USAGE_DB = HOME .. "/.local/state/smelt/smelt.db"

local function fmt_num(s)
  local n = tostring(s):reverse():gsub("(%d%d%d)", "%1,"):reverse()
  return (n:gsub("^,", ""))
end

-- /usage stays empty on this provider (subscription keys report no
-- dollar cost), so show the subscription windows first and today's
-- token totals from smelt's own usage table. Each line is its own
-- notice: the toast only shows one line, /messages keeps them all.
-- /usage stays empty on this provider (subscription keys report no
-- dollar cost), so /muse-usage shows the subscription windows and
-- today's token totals from smelt's own usage table in a dialog:
-- toasts only ever show one line, a dialog shows them all at once.
smelt.cmd.register("muse-usage", function()
  smelt.spawn(function()
    local lines = { "## Muse subscription" }
    local mu = smelt.process.run("muse", { "usage" }, { timeout_ms = 30000 })
    local windows = 0
    if mu and mu.exit_code == 0 and mu.stdout then
      for line in mu.stdout:gmatch("[^\n]+") do
        if line:find("^Window:") then
          windows = windows + 1
          lines[#lines + 1] = "- window: " .. line:gsub("^Window:%s*", "")
        elseif line:find("^Weekly:") then
          windows = windows + 1
          lines[#lines + 1] = "- weekly: " .. line:gsub("^Weekly:%s*", "")
        end
      end
    end
    if windows == 0 then
      lines[#lines + 1] = "- windows unavailable (muse usage failed)"
    end
    local db = smelt.process.run("sqlite3", {
      USAGE_DB,
      "select coalesce(sum(calls),0), coalesce(sum(prompt_tokens),0), "
        .. "coalesce(sum(completion_tokens),0), "
        .. "coalesce(sum(cache_read_tokens),0), "
        .. "coalesce(sum(reasoning_tokens),0) from usage "
        .. "where timestamp_ms >= (strftime('%s','now','localtime','start of day') * 1000) "
        .. "and model like 'muse-%'",
    }, { timeout_ms = 10000 })
    local today = nil
    if db and db.exit_code == 0 and db.stdout then
      local calls, p, c, cache, r =
        db.stdout:match("(%d+)|(%d+)|(%d+)|(%d+)|(%d+)")
      if calls then
        today = string.format(
          "## Today (muse models)\n- calls: %s\n- input: %s tokens\n"
            .. "- output: %s tokens\n- cache read: %s tokens\n"
            .. "- reasoning: %s tokens",
          fmt_num(calls), fmt_num(p), fmt_num(c), fmt_num(cache),
          fmt_num(r))
      end
    end
    lines[#lines + 1] = today or "## Today\n- no usage rows yet"
    local body = table.concat(lines, "\n")
    local shown = pcall(function()
      local win = smelt.dialog.text({ markdown = body })
      smelt.dialog.new({
        title = "muse usage",
        panels = { { win, height = "fit" } },
      })
    end)
    if not shown then
      smelt.notify.info(body, SOURCE)
    end
  end)
end, { desc = "muse-api: subscription windows and today's token usage" })

smelt.cmd.register("muse-mint", function()
  smelt.spawn(function()
    local result, err = smelt.process.run(MINT_CMD, { "mint" }, { timeout_ms = 60000 })
    if not result then
      smelt.notify.error("muse-mint failed: " .. tostring(err), SOURCE)
      return
    end
    -- The minted key is on stdout; never print it.
    if result.exit_code ~= 0 then
      local detail = (result.stderr or ""):gsub("%s+$", "")
      smelt.notify.error("muse-mint failed: " .. detail, SOURCE)
      return
    end
    local expiry = key_expiry()
    if expiry then
      smelt.notify.info("minted a new key, expires: " .. expiry, SOURCE)
    else
      smelt.notify.info("minted a new key", SOURCE)
    end
  end)
end, { desc = "muse-api: mint a 24h subscription key" })

-- Warn early, once per load, when the path cannot work yet.
smelt.spawn(function()
  if not file_exists(IDENTITY_FILE) then
    smelt.notify.error(
      "muse-api: no identity. Run in a terminal first: muse-http-bridge login",
      SOURCE)
  elseif not proxy_ok() then
    smelt.notify.error(
      "muse-api: proxy is not responding (127.0.0.1:48174). "
        .. "Start it: systemctl --user start fx-muse-proxy",
      SOURCE)
  end
end)
```

Then load it from `~/.config/smelt/init.lua`:

```lua
require("muse-api")
smelt.settings.defaults = { model = "muse-api/muse-ember-1.1" }
```

The file registers the `muse-api` provider and adds `/muse-doctor`
and `/muse-mint`. If the proxy or the login is missing, it says so at
startup with the exact fix. Restart smelt (or `/reload`) after saving.

## [Fx](https://github.com/vercel-labs/fx)

In `~/.fx/settings.json`, point a Responses provider at the proxy:

```json
"muse-api": {
  "protocol": "openai-responses",
  "base_url": "http://127.0.0.1:48174/v1",
  "auth": { "type": "none" },
  "fetch_models": false,
  "model_metadata": {
    "muse-ember-1.1": {
      "context_window": 1007997,
      "max_output_tokens": 128000,
      "supports_tool_use": true,
      "supports_vision": true,
      "reasoning_efforts": {
        "low":    { "reasoning": { "effort": "low" } },
        "medium": { "reasoning": { "effort": "medium" } },
        "high":   { "reasoning": { "effort": "high" } },
        "xhigh":  { "reasoning": { "effort": "xhigh" } },
        "max":    { "reasoning": { "effort": "max" } }
      }
    }
  }
}
```

Then `fx provider muse-api` (or `fx ask --provider muse-api`).

## Verified

Both clients pass the same live chain — create a file, edit it, read it
back, byte-exact result — against this proxy:

```sh
cargo test            # offline unit tests (alias table, collisions)
sh tests/run_e2e.sh   # live: proxy + smelt + fx, spends quota
```

Measured on the author's machine: the proxy idles at about 8 MB RSS
(a `muse serve` setup needs several hundred MB) and a full tool chain
finishes in about 9–11 s in both clients. Test notes: smelt runs pin
`--mode yolo` (its read-mode sandbox blocks writes) and fx runs use
`--full-access`; prompts pass absolute file paths.

Extra tool names can be aliased without a rebuild:
`EXTRA_ALIASES=name=alias,name2=alias2 muse-http-bridge proxy`.

## Resource use

Measured on the author's machine (2026-12-14) by sampling `/proc`
while real requests ran. One run per row; wall time varies with the
model, RAM and CPU are stable. The tool chain is the same job for
every row (create a file, edit it, read it back; byte-exact result
in all three).

Simple prompt ("say OK"):

| Client | Wall | Client CPU | Client RAM |
|---|---|---|---|
| smelt via this proxy | 3.5 s | 0.29 s | 41 MB |
| fx via this proxy | 2.0 s | 0.02 s | 7 MB |
| `muse exec` (official) | 6.6 s | 0.74 s | 272 MB |

Tool chain:

| Setup | Wall | Total CPU | Total RAM |
|---|---|---|---|
| smelt (41–45 MB) + proxy (8 MB) | 7.7 s | 0.36 s | ~53 MB |
| fx (9 MB) + proxy (8 MB) | 8.6 s | 0.08 s | ~17 MB |
| `muse exec` alone | 16.9 s | 1.47 s | ~268 MB |

The proxy itself: 8.1 MB RAM idle and under load, 0.000 s CPU over a
5 s idle window, 0.015–0.017 s CPU per full tool chain, and a 3 MB
binary on disk. In other words, driving Muse through the official
client costs roughly 270 MB and twenty times the CPU of the fx path
for the same job; the bridge adds about 8 MB on top of whichever
client you already run.

## Risks

Using a subscription key outside the Muse client sits in a grey
area of Meta's Model API terms (§3.2); an account can be suspended.
The pay-as-you-go Model API key used directly with these clients is
the official, no-risk alternative. Never commit `identity.json` or
`model-api-key`; both are listed in `.gitignore`.
