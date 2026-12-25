-- Quota and spend of the harnesses: `{usage}` in the bar, and the card behind /usage.
--
-- It comes with eixo and is also the example of a plugin. `eixo customize copy usage` puts a
-- copy into your plugins folder, which then runs in its place.
--
-- Options, in settings.json under plugins.usage:
--   warn_at   percentage from which a quota is yellow (70)
--   alert_at  percentage from which it is red (90)

local warn_at = tonumber(eixo.options.warn_at) or 70
local alert_at = tonumber(eixo.options.alert_at) or 90

local data = {}     -- what the bridge said last, by harness
local loading = {}  -- latest request sequence number for each in-flight harness
local seq = 0
local selected      -- the harness whose tab is open
local show_all = false

local LONGER = { wk = "week", mo = "month" }

local function color_of(percent, calm)
  if percent >= alert_at then return "red" end
  if percent >= warn_at then return "yellow" end
  return calm
end

-- The bar ----------------------------------------------------------------------------------------

-- `text` is the short form of the bridge, such as "5h 19% · week 36%" or "today $3.20".
local function show_in_bar(text)
  local pieces = {}
  for part in ((text or "") .. "·"):gmatch("(.-)·") do
    part = part:match("^%s*(.-)%s*$")
    local tag, value = part:match("^(.-)%s+(%S+)$")
    value = value or part
    if value ~= "" then
      local percent = tonumber(part:match("([%d.]+)%%"))
      local color = value:find("$", 1, true) and "yellow" or color_of(percent or 0, "cyan")
      if #pieces > 0 then table.insert(pieces, { " · ", "muted" }) end
      if tag then table.insert(pieces, { (LONGER[tag] or tag) .. " ", "muted" }) end
      table.insert(pieces, { value, color .. " underline" })
    end
  end
  eixo.bar(pieces, { click = "/usage" })
end

-- What there is to know --------------------------------------------------------------------------

local function request(driver, fresh)
  local session = eixo.session()
  seq = seq + 1
  local token = seq
  loading[driver] = token
  eixo.call("usage.summary", {
    driver = driver,
    sessionId = driver == session.driver and session.id or nil,
    cwd = session.cwd,
    fresh = fresh,
  }, function(result, err)
    if loading[driver] ~= token then return end
    loading[driver] = nil
    data[driver] = result or { error = err }
    if result and result.quotaPill and driver == eixo.session().driver then
      show_in_bar(result.quotaPill)
    end
  end)
end

local function request_missing(drivers)
  for _, driver in ipairs(drivers) do
    if not data[driver.id] and not loading[driver.id] then request(driver.id, false) end
  end
end

-- The harness of the session, and the others that are set up and know their quota.
local function harnesses()
  local active = eixo.session().driver
  local found = {}
  for _, harness in ipairs(eixo.harnesses()) do
    if harness.id == active or (harness.configured and harness.usage) then
      table.insert(found, harness)
    end
  end
  if #found == 0 then found[1] = eixo.harness(active) end
  return found
end

eixo.on("usage.updated", function(usage)
  if not usage then return end
  if usage.quotaPill then show_in_bar(usage.quotaPill) end
  if usage.windows or usage.spend or usage.unavailable then data[eixo.session().driver] = usage end
end)

eixo.on("session.models_updated", function(update)
  if not update then return end
  if update.quotaPill then show_in_bar(update.quotaPill) end
end)

eixo.on("session.changed", function() show_in_bar(nil) end)

eixo.on("harnesses.updated", function()
  if eixo.is_open() and show_all then request_missing(harnesses()) end
end)

-- The card ---------------------------------------------------------------------------------------

local function add_windows(rows, windows)
  for _, window in ipairs(windows) do
    local label = (window.label or ""):match("^%s*(.-)%s*$")
    if label == "" then label = "limit" end
    local percent = window.usedPercent or 0
    table.insert(rows, {
      label = LONGER[label] or label,
      gauge = percent,
      color = color_of(percent, "green"),
      note = window.resetsAt and eixo.fmt.countdown(window.resetsAt),
    })
  end
end

local function add_spend(rows, spend)
  local plan, team = spend.planName or "", spend.teamName or ""
  if plan ~= "" then
    local value = team ~= "" and plan .. " · " .. team or plan
    table.insert(rows, { label = "Plan", value = { { value, "fg_bright" } } })
  elseif team ~= "" then
    table.insert(rows, { label = "Team", value = { { team, "fg_bright" } } })
  end
  local function dollars(n) return { ("$%.2f"):format(n or 0), "yellow bold" } end
  local reset = spend.cycleEndIso and eixo.fmt.countdown(spend.cycleEndIso)
  table.insert(rows, { label = "Today", value = { dollars(spend.todayCostUsd) } })
  table.insert(rows, {
    label = "Month",
    value = { dollars(spend.monthCostUsd), { reset and "  " .. reset or "", "muted" } },
  })
  local models = spend.topModels or {}
  if #models > 0 then table.insert(rows, { heading = "Top Models" }) end
  for i = 1, math.min(#models, 4) do
    local model = models[i]
    local tokens = model.totalTokens or 0
    table.insert(rows, {
      label = { "  " .. (model.model or "cursor"), "fg" },
      value = {
        { ("$%.2f"):format(model.costUsd or 0), "yellow" },
        { tokens > 0 and "  " .. eixo.fmt.tokens(tokens) .. " tok" or "", "muted" },
      },
    })
  end
end

local function add_harness(rows, harness, session, many)
  local active = harness.id == session.driver
  local usage = data[harness.id]
  local name = active and session.display_name or harness.name
  local model = { session.model or "", many and "fg_soft" or "fg_bright" }
  if many then
    local title = { { harness.icon .. " ", harness.color .. " bold" } }
    table.insert(title, { name, active and "accent bold" or "fg_bright bold" })
    if active then
      table.insert(title, { "  ● active", "green bold" })
      if model[1] ~= "" then
        table.insert(title, { " · ", "muted" })
        table.insert(title, model)
      end
    end
    if usage and loading[harness.id] then table.insert(title, { "  refreshing…", "muted italic" }) end
    table.insert(rows, title)
  else
    local title = { { name, "accent bold" } }
    if model[1] ~= "" then
      table.insert(title, { " · ", "muted" })
      table.insert(title, model)
    end
    if usage and loading[harness.id] then table.insert(title, { "  refreshing…", "muted italic" }) end
    table.insert(rows, title)
  end
  if not show_all then table.insert(rows, { divider = true }) end

  if not usage then
    table.insert(rows, { { "Loading usage limits…", "muted" } })
  elseif usage.error then
    table.insert(rows, { { "Error: " .. usage.error, "red" } })
  elseif usage.windows and #usage.windows > 0 then
    add_windows(rows, usage.windows)
    if usage.stale then
      table.insert(rows, { { "From before: the harness does not answer now.", "muted italic" } })
    end
  elseif usage.spend then
    add_spend(rows, usage.spend)
  else
    local why = usage.unavailable and usage.unavailable.message
    table.insert(rows, { { why or "No usage limits reported for this harness yet.", "muted" } })
  end
end

local function add_session(rows, session)
  local tokens, team = session.tokens, session.team
  if tokens.turns == 0 and not tokens.input and not tokens.cache_percent
    and not tokens.cache_expires_at then
    return
  end
  table.insert(rows, { divider = true })
  local title = "Session Tokens & Cost"
  if show_all then title = title .. " (" .. session.harness .. ")" end
  table.insert(rows, { heading = title })

  local cache = {}
  if tokens.cache_percent then
    local hit = tokens.cache_percent
    local color = hit >= 60 and "green" or hit >= 25 and "yellow" or "fg_soft"
    table.insert(cache, { ("%.0f%% hit"):format(hit), color .. " bold" })
  end
  if tokens.cache_expires_at then
    local text, state = eixo.fmt.expiry(tokens.cache_expires_at)
    local looks = { warm = { "● ", "green" }, soon = { "◐ ", "yellow" }, expired = { "○ ", "red" } }
    if text then
      if #cache > 0 then table.insert(cache, { " · ", "muted" }) end
      table.insert(cache, { looks[state][1] .. text, looks[state][2] })
    end
  end
  if #cache > 0 then table.insert(rows, { label = "Cache", value = cache }) end

  local count = eixo.fmt.tokens
  local input, output = tokens.input or 0, tokens.output or 0
  if input > 0 or output > 0 then
    local text = ("in %s (%s cached) · out %s"):format(
      count(input), count(tokens.cached or 0), count(output))
    if (tokens.reasoning or 0) > 0 then
      text = text .. " (" .. count(tokens.reasoning) .. " reas)"
    end
    table.insert(rows, { label = "Tokens", value = { { text, "fg" } } })
  end

  if tokens.priced_turns > 0 then
    local cost = { { "~" .. eixo.fmt.usd(tokens.cost) .. " API eq.", "fg_bright bold" } }
    if tokens.saved >= 0.0005 then
      table.insert(cost, { " · saved ", "muted" })
      table.insert(cost, { "~" .. eixo.fmt.usd(tokens.saved), "green bold" })
    end
    if tokens.fast_premium >= 0.005 then
      table.insert(cost, { " (+" .. eixo.fmt.usd(tokens.fast_premium) .. " fast)", "yellow" })
    end
    table.insert(rows, { label = "Est Cost", value = cost })
  end

  if team.executors > 0 then
    local text = ("%d %s · in %s (%.0f%% cached) · out %s · ~%s"):format(
      team.executors, team.executors == 1 and "executor" or "executors",
      count(team.input), team.cached_percent, count(team.output), eixo.fmt.usd(team.cost))
    table.insert(rows, { label = "+ Team", value = { { text, "fg_bright" } } })
  end
end

local stop_clock -- ends the timer that keeps the times on the card right

local function card()
  local session = eixo.session()
  local list = harnesses()
  local many = #list > 1
  show_all = show_all and many
  local at = 1
  for i, harness in ipairs(list) do
    if harness.id == session.driver then at = i end
  end
  for i, harness in ipairs(list) do
    if harness.id == selected then at = i end
  end

  local view = { title = "Usage", tabs = {}, rows = {}, on_close = stop_clock }
  local key = eixo.key("/usage") or "/usage"
  if show_all then
    view.badge = { ("All (%d) · %s"):format(#list, key), "cyan" }
  elseif many then
    view.badge = ("%d/%d · %s"):format(at, #list, key)
  else
    view.badge = key
  end

  local function toggle_all()
    show_all = not show_all
    if show_all then request_missing(list) end
  end
  local function refresh()
    for i, harness in ipairs(list) do
      if show_all or i == at then request(harness.id, true) end
    end
  end
  view.actions = { { key = "r", label = "refresh", run = refresh } }
  if many then
    table.insert(view.actions, { key = "a", label = show_all and "single" or "show all", run = toggle_all })
    for i, harness in ipairs(list) do
      table.insert(view.tabs, {
        label = harness.name,
        active = harness.id == session.driver,
        selected = not show_all and i == at,
        run = function()
          selected, show_all = harness.id, false
          request_missing({ harness })
        end,
      })
    end
    table.insert(view.tabs, { label = "All", right = true, selected = show_all, run = toggle_all })
  end

  local rows = view.rows
  for i, harness in ipairs(list) do
    if show_all or i == at then
      if #rows > 0 then table.insert(rows, { divider = true }) end
      add_harness(rows, harness, session, many)
    end
  end
  if (show_all or list[at].id == session.driver) and data[session.driver] then
    add_session(rows, session)
  end
  return view
end

eixo.command({
  name = "usage",
  description = "Quota & usage",
  shortcut = "Ctrl+U",
  run = function()
    selected, show_all = eixo.session().driver, false
    request(selected, true)
    if stop_clock then stop_clock() end
    stop_clock = eixo.every(1, function() end)
    eixo.open(card)
  end,
})

-- Edited while a session is open: what the bar showed is gone, so ask for it.
if eixo.session().id then request(eixo.session().driver, false) end
