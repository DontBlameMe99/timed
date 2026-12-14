local function snapshot(event)
  local get_setting = noctalia.getSetting
  local get_color = noctalia.getColor
  local fixed = {
    setting = {},
    colors = {},
  }
  if M.entry == "timed" then
    fixed.bar = {
      vertical = callFn(barWidget and barWidget.isVertical),
      output_name = callFn(barWidget and barWidget.outputName),
    }
  end
  for _, path in ipairs(SETTING_PATHS) do
    fixed.setting[path] = callFn(get_setting, path)
  end
  for _, role in ipairs(COLOR_ROLES) do
    fixed.colors[role] = callFn(get_color, role)
  end
  local live = {
    now_ms = callFn(noctalia.nowMs) or 0,
    timed_state_version = STATE_VERSION,
  }
  -- These keys ride on every event, not only the events that read them
  -- today. A first read happens on whatever event arrives first (a service
  -- load, a panel open, a first command), and gating on event names would
  -- strand that read on an empty value if dispatch ever changes.
  live.timed_last_command = noctalia.state.get("timed.lastCommand")
  if M.entry == "service" then
    live.timed_command = noctalia.state.get("timed.command")
  end
  if M.entry == "panel" then
    live.timed_colors = noctalia.state.get("timed.colors")
  end
  return live, fixed
end