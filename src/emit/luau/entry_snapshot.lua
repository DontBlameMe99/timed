  if entry == "timed" then
    SETTING_PATHS = { "shell.font_family" }
  elseif entry == "panel" or entry == "launcher" then
    SETTING_PATHS = { "shell.time_format", "shell.date_format" }
    COLOR_ROLES = {}
  else
    SETTING_PATHS = {}
    COLOR_ROLES = {}
  end