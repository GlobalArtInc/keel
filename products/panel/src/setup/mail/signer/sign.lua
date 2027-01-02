local logger = require "rspamd_logger"
local util = require "rspamd_util"

local KEYS = "/var/lib/keel-panel-dkim"
local SENDERS = "/etc/postfix/keel/keel-panel-senders"
local LIMITED = "/var/lib/keel-mail-filter/limited"
local LOCAL = "keel-local"
local SUBMIT = "keel-submit"
local PER_HOUR = 200
local MINUTES = 60
local HOUR = 3600

local NOT_YOURS = "The letter must have one From with one address, and that address "
  .. "must belong to the mailbox that has signed in"
local TOO_MANY = "This mailbox has reached its limit of %d recipients an hour, try again later"
local UNCHECKED = "The mail filter of this server cannot check the letter now, try again later"

local signers = rspamd_config:add_map({
  type = "map",
  url = KEYS .. "/signers",
  description = "uid and domain to selector",
})
local limits = rspamd_config:add_map({
  type = "map",
  url = KEYS .. "/limits",
  description = "recipients of a mailbox an hour",
})
local senders = rspamd_config:add_map({
  type = "map",
  url = SENDERS,
  description = "address to the mailbox that may send from it",
})

local spent = {}
local told = {}

local function only_header(task, name)
  local found = task:get_header_full(name)
  if found and #found == 1 then
    return found[1].value
  end
end

local function daemon_of(task)
  local daemon = task:get_request_header("MTA-Name")
  return daemon and tostring(daemon)
end

local function is_submitted(task)
  local daemon = daemon_of(task)
  return daemon == SUBMIT or (daemon ~= LOCAL and task:get_user() ~= nil)
end

local function sender_uid(task)
  if daemon_of(task) ~= LOCAL then
    return nil
  end
  local origin = only_header(task, "X-Keel-Origin")
  return origin and origin:match("^%d+$")
end

local function only_from(task)
  if not only_header(task, "From") then
    return nil
  end
  local addresses = task:get_from("mime")
  if not addresses or #addresses ~= 1 or not addresses[1].flags.valid then
    return nil
  end
  return addresses[1]
end

local function domain_of(address)
  return address.domain:lower():match("^[a-z0-9.-]+$")
end

local function from_domain(task)
  local address = only_from(task)
  return address and domain_of(address)
end

local function names_from_once(task)
  local found = 0
  for line in tostring(task:get_raw_headers()):gmatch("[^\r\n]+") do
    if line:lower():match("^from%s*:") then
      found = found + 1
    end
  end
  return found == 1
end

local function login_of(task)
  local login = task:get_user()
  return login and login ~= "" and login:lower() or nil
end

local function owner_of(user, domain)
  local owner = senders:get_key(user .. "@" .. domain)
  if not owner then
    local untagged = user:match("^([^+]+)%+")
    owner = untagged and senders:get_key(untagged .. "@" .. domain)
  end
  return owner and owner:lower()
end

local function submitted_domain(task)
  local login = login_of(task)
  local address = login and names_from_once(task) and only_from(task)
  local domain = address and domain_of(address)
  if domain and owner_of(address.user:lower(), domain) == login then
    return domain
  end
end

local function signature(task)
  local owner, domain
  if is_submitted(task) then
    owner, domain = "box", submitted_domain(task)
  else
    owner = sender_uid(task)
    domain = owner and from_domain(task)
  end
  local selector = domain and signers and signers:get_key(owner .. ":" .. domain)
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

local function limit_of_an_hour()
  local limit = limits and tonumber(limits:get_key("hour") or nil)
  return limit and limit >= 1 and math.floor(limit) or PER_HOUR
end

local function has_room_for(login, recipients, limit)
  local now = math.floor(util.get_ticks() / MINUTES)
  local minutes = spent[login] or {}
  local sum = 0
  for minute, count in pairs(minutes) do
    if now - minute > MINUTES then
      minutes[minute] = nil
    else
      sum = sum + count
    end
  end
  if sum + recipients > limit then
    return false
  end
  minutes[now] = (minutes[now] or 0) + recipients
  spent[login] = minutes
  return true
end

local function tell_the_panel(task, login)
  local now = os.time()
  if told[login] and math.abs(now - told[login]) < MINUTES then
    return
  end
  told[login] = now
  local lines = {}
  for name, at in pairs(told) do
    if now - at > HOUR then
      told[name] = nil
    else
      lines[#lines + 1] = string.format("%d %s\n", at, name)
    end
  end
  local file, why = io.open(LIMITED .. ".new", "w")
  if file then
    local is_written
    is_written, why = file:write(table.concat(lines))
    local is_closed, unclosed = file:close()
    if is_written and is_closed then
      file, why = os.rename(LIMITED .. ".new", LIMITED)
    else
      file, why = nil, why or unclosed
    end
  end
  if not file then
    logger.errx(task, "the panel is not told that %s has reached its limit: %s", login, why)
  end
end

local function verdict(task)
  local login = login_of(task)
  if not login or not senders or senders:get_nelts() == 0 then
    logger.errx(task, "a letter of a mail program is put off: %s",
      login and "no address of a mailbox is known" or "postfix does not name who has signed in")
    return "soft reject", UNCHECKED
  end
  if not submitted_domain(task) then
    logger.warnx(task, "a letter of %s is refused: its From is not an address of that mailbox", login)
    return "reject", NOT_YOURS
  end
  local recipients = task:get_recipients("smtp")
  local limit = limit_of_an_hour()
  if not has_room_for(login, math.max(1, recipients and #recipients or 0), limit) then
    logger.warnx(task, "a letter of %s is put off: %s recipients an hour is the limit", login, limit)
    tell_the_panel(task, login)
    return "soft reject", string.format(TOO_MANY, limit)
  end
end

local function check_the_submitted(task)
  local is_done, action, message = pcall(function()
    if is_submitted(task) then
      return verdict(task)
    end
  end)
  if not is_done then
    logger.errx(task, "a letter of a mail program is put off: %s", action)
    action, message = "soft reject", UNCHECKED
  end
  if action then
    task:set_pre_result({ action = action, message = message, module = "keel" })
  end
end

rspamd_config:register_symbol({
  name = "KEEL_SUBMIT",
  type = "prefilter",
  flags = "empty",
  priority = 10,
  callback = check_the_submitted,
})
