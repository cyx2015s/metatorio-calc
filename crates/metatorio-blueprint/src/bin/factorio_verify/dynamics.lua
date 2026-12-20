-- Read-only, opt-in transport cut. Count at hand release, not at both
-- ends of a transfer. Stock already inside a bypass receiver cannot be
-- credited to production. No entities are inserted into the blueprint.
local flow = {}

-- An unsupported transfer should invalidate the audit of its own case
-- without aborting the benchmark or modifying the physical verdict.
local function fail(run, message)
  run.flow = nil
  run.flow_error = "flow audit: " .. message
end

local function key(s)
  return s.name .. "@" .. (s.quality or "normal")
end

local function position(x, y)
  return math.floor(x * 2 + 0.5) .. "," .. math.floor(y * 2 + 0.5)
end

local function held(arm)
  local s = arm.held_stack
  if s.valid_for_read then return s.name .. "@" .. s.quality.name, s.count end
  return nil, 0
end

function flow.start(run, cfg)
  local surf = game.surfaces[run.surface_name]
  local a = {arms={}, all={}, boxes={}, items={}, frames={}}
  run.flow = a
  local function where(e)
    return position(e.position.x - run.dx, e.position.y - run.dy)
  end
  local exclude, machines, feeds, ports, dedicated = {}, {}, {}, {}, {}
  for _,p in ipairs(cfg.exclude) do exclude[position(p[1],p[2])] = true end
  for _,e in pairs(surf.find_entities_filtered{type={"assembling-machine","furnace"}}) do
    machines[where(e)] = e
  end
  for _,spec in ipairs(cfg.items) do
    local item = {signal={name=spec.name,quality=spec.quality}, branches={}, auxiliary=0}
    a.items[spec.key] = item
    for _,group in ipairs(spec.receivers) do
      local counter = {machines={}, drops=0}
      table.insert(item.branches, counter)
      if group.single then counter.hands = {arms=0,source=0,batch=0,destination=0} end
      for _,p in ipairs(group.points) do
        local e = machines[position(p[1],p[2])]
        if not e then return fail(run, "missing machine for " .. spec.key) end
        table.insert(counter.machines,e)
        local id = e.unit_number
        ports[id] = ports[id] or {}
        ports[id][spec.key] = counter
        if counter.hands then dedicated[id] = counter.hands end
      end
    end
    for _,p in ipairs(spec.feeds) do feeds[position(p[1],p[2])] = spec.key end
  end
  local found = {}
  for _,arm in pairs(surf.find_entities_filtered{type="inserter"}) do
    local at = where(arm)
    if not exclude[at] then
      table.insert(a.all, arm)
      local dest = arm.drop_target
      local incoming = dest and ports[dest.unit_number]
      if incoming or feeds[at] then
        local k, n = held(arm)
        local hands = incoming and dedicated[dest.unit_number]
        if hands then hands.arms = hands.arms + 1 end
        table.insert(a.arms, {entity=arm, receiver=incoming, feed=feeds[at], key=k, n=n, hands=hands})
        if incoming then found[dest.unit_number] = true end
        feeds[at] = nil
      end
    end
  end
  if next(feeds) then return fail(run, "missing auxiliary hand") end
  for id,_ in pairs(ports) do
    if not found[id] then return fail(run, "requires hand-fed consumers, missing input at " .. id) end
  end
  for _,e in pairs(surf.find_entities_filtered{type={"container","logistic-container"}}) do
    if not exclude[where(e)] then table.insert(a.boxes,e) end
  end
end

function flow.advance(run)
  local a = run.flow
  for _,arm in ipairs(a.arms) do
    if not arm.entity.valid then return fail(run, "missing delivery hand") end
    local h = arm.hands
    if h then
      local status = arm.entity.status
      if status == defines.entity_status.waiting_for_source_items then h.source = h.source + 1
      elseif status == defines.entity_status.waiting_for_more_items then h.batch = h.batch + 1
      elseif status == defines.entity_status.waiting_for_space_in_destination then h.destination = h.destination + 1 end
    end
    local k, n = held(arm.entity)
    local delivered = arm.n - (arm.key == k and math.min(n,arm.n) or 0)
    if delivered > 0 then
      if arm.feed then
        if arm.key ~= arm.feed then return fail(run, "unexpected auxiliary intake " .. arm.key) end
        local item = a.items[arm.feed]
        item.auxiliary = item.auxiliary + delivered
      elseif arm.receiver[arm.key] then
        local r = arm.receiver[arm.key]
        r.drops = r.drops + delivered
      end
    end
    arm.key, arm.n = k, n
  end
end

function flow.sample(run, tick, belts)
  local a = run.flow
  local sample = {tick=tick, items={}}
  for k,item in pairs(a.items) do
    local v = {auxiliary=item.auxiliary, belts=belts[k] or 0, boxes=0, carried=0, branches={}}
    sample.items[k] = v
    for _,b in ipairs(item.branches) do
      local count, empty = 0,0
      for _,e in ipairs(b.machines) do
        if not e.valid then return fail(run, "missing receiver") end
        local inv = e.get_inventory(defines.inventory.crafter_input)
        local n = inv and inv.get_item_count(item.signal) or 0
        if n == 0 then empty = empty + 1 end
        count = count + n
      end
      local h = b.hands
      table.insert(v.branches, {dropped=b.drops, stock=count, empty=empty,
        hands=h and {arms=h.arms,source=h.source,batch=h.batch,destination=h.destination} or nil})
    end
  end
  for _,e in ipairs(a.boxes) do
    if not e.valid then return fail(run, "missing buffer") end
    local inv = e.get_inventory(defines.inventory.chest)
    if inv then
      for _,s in pairs(inv.get_contents()) do
        local v = sample.items[key(s)]
        if v then v.boxes = v.boxes + s.count end
      end
    end
  end
  for _,arm in ipairs(a.all) do
    if not arm.valid then return fail(run, "missing hand") end
    local k,n = held(arm)
    local v = sample.items[k]
    if v then v.carried = v.carried + n end
  end
  table.insert(a.frames, sample)
end

return flow
