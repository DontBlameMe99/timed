local function writeRequest(request)
  sequence += 1
  local target = REQUEST_DIR .. "/" .. string.format("%012d", sequence) .. ".json"
  local live, fixed = snapshot(request.event)
  for key, value in pairs(live) do
    fixed[key] = value
  end
  M.host = fixed
  request.host = M.host
  local ok, err = noctalia.writeFile(target, encodeRequest(request))
  if not ok then
    noctalia.removeFile(target)
    noctalia.log("noctalia bridge: spool write failed: " .. tostring(err))
  end
end