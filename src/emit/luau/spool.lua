local function encodeRequest(request)
  local head = noctalia.json.encode({
    boot = request.boot,
    entry = request.entry,
    event = request.event,
    payload = request.payload or {},
  })
  local host = noctalia.json.encode(M.host)
  if type(head) == "string" and type(host) == "string"
    and head:sub(1, 1) == "{" and head:sub(-1, -1) == "}"
    and host:sub(1, 1) == "{" and host:sub(-1, -1) == "}" then
    return string.sub(head, 1, -2)
      .. ',"config":' .. CONFIG_JSON
      .. ',"state":' .. STATE_JSON
      .. ',"host":' .. host .. "}"
  end
  return noctalia.json.encode(encodeBytes(request))
end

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