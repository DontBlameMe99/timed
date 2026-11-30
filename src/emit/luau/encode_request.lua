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