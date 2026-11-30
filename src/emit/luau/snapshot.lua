local function snapshot(event)
  local fixed = {
    setting = {},
    colors = {},
  }
  if M.entry == "timed_indicator" then
    fixed.bar = {
      vertical = invoke(barWidget, "isVertical"),
      output_name = invoke(barWidget, "outputName"),
    }
  end
  for _, path in ipairs(SETTING_PATHS) do
    fixed.setting[path] = invoke(noctalia, "getSetting", path)
  end
  for _, role in ipairs(COLOR_ROLES) do
    fixed.colors[role] = invoke(noctalia, "getColor", role)
  end
  local live = {
    now_ms = invoke(noctalia, "nowMs") or 0,
    timed_state_version = STATE_VERSION,
  }
  if event == "load" or event == "activate" or event == "action"
    or event == "right_click" then
    live.timed_last_command = noctalia.state.get("timed.lastCommand")
  end
  if M.entry == "service" and event == "load" then
    live.timed_command = noctalia.state.get("timed.command")
  end
  if M.entry == "panel" and event == "open" then
    live.timed_colors = noctalia.state.get("timed.colors")
  end
  return live, fixed
end