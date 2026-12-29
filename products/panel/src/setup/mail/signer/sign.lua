local logger = require "rspamd_logger"

local KEYS = "/var/lib/keel-panel-dkim"
local LOCAL = "keel-local"

local signers = rspamd_config:add_map({
  type = "map",
  url = KEYS .. "/signers",
  description = "uid and domain to selector",
})

local function only_header(task, name)
  local found = task:get_header_full(name)
  if found and #found == 1 then
    return found[1].value
  end
end

local function sender_uid(task)
  local daemon = task:get_request_header("MTA-Name")
  if not daemon or tostring(daemon) ~= LOCAL then
    return nil
  end
  local origin = only_header(task, "X-Keel-Origin")
  return origin and origin:match("^%d+$")
end

local function from_domain(task)
  if not only_header(task, "From") then
    return nil
  end
  local addresses = task:get_from("mime")
  if not addresses or #addresses ~= 1 or not addresses[1].flags.valid then
    return nil
  end
  return addresses[1].domain:lower():match("^[a-z0-9.-]+$")
end

local function signature(task)
  local uid = sender_uid(task)
  local domain = uid and from_domain(task)
  local selector = domain and signers and signers:get_key(uid .. ":" .. domain)
  if not selector or not selector:match("^[a-z0-9-]+$") then
    return nil
  end
  return {
    domain = domain,
    selector = selector,
    key = string.format("%s/%s_%s.key", KEYS, domain, selector),
  }
end

function keel_signs(task)
  local is_done, answer = pcall(signature, task)
  if is_done then
    return answer
  end
  logger.errx(task, "the mail goes unsigned: %s", answer)
  return nil
end
