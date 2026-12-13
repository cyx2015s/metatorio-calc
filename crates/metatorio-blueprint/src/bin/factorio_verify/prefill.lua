-- Hold only crafting machines. The player's inlet belts, power, arms
-- and circuit conditions stay in control of how much will actually fit.
local prefill = {}

function prefill.begin(run, surf, inlets, deferred)
  local stopped, probes = {}, {}
  local machines = deferred or 0
  -- Modded factories keep the crafters as ghosts until release. A single
  -- script flag cannot represent two independent reasons to stop a machine.
  if not deferred then
    for _,e in pairs(surf.find_entities_filtered{type={"assembling-machine","furnace"}}) do
      machines = machines + 1
      if e.disabled_by_script then
        table.insert(run.failure_reasons, "already disabled by script before prefill: " .. e.name)
      else
        e.disabled_by_script = true
        if e.disabled_by_script then
          stopped[#stopped+1] = e
        else
          table.insert(run.failure_reasons, "could not pause " .. e.name)
        end
      end
    end
  end
  for _,p in ipairs(inlets) do
    local e = surf.find_entities_filtered{
      type="transport-belt", position={p.x + run.dx + 0.5, p.y + run.dy + 0.5}, limit=1
    }[1]
    if e then
      probes[#probes+1] = {belt=e, spec=p}
    else
      table.insert(run.failure_reasons, "missing input belt " .. p.name .. " at " .. p.x .. "," .. p.y)
    end
  end
  run.pending = {stopped=stopped, probes=probes, deferred=deferred}
  run.prefill = {
    ticks=0, machines=machines, resumed=0, completed=0, stable_ticks=0,
    inlets=#inlets, blocked=0, entry_items=0, timed_out=false,
    peak_unexpected_units=0, perishables={},
  }
end

-- A belt running at capacity can also be full. Require a stationary
-- queue on both sides of the first production tile, not the test chest.
-- Sample on consecutive ticks so motion cannot alias the belt period.
local function backed_up(probe)
  local belt = probe.belt
  if not belt.valid then return false, 0 end
  local still, items = true, 0
  for i=1,2 do
    local line = belt.get_transport_line(i)
    local n = #line
    local tail = n > 0 and line.get_item_position(n) or -1
    local first = n > 0 and line[1]
    if not first or first.name ~= probe.spec.name or (first.quality and first.quality.name or "normal") ~= probe.spec.quality
        or line.can_insert_at_back() or tail ~= probe[i] then
      still = false
    end
    probe[i] = tail
    items = items + line.get_item_count()
  end
  return still, items
end

function prefill.finished(run, elapsed, cfg)
  local f = run.prefill
  f.ticks, f.blocked, f.entry_items = elapsed, 0, 0
  local missing
  for _,probe in ipairs(run.pending.probes) do
    local ok, n = backed_up(probe)
    if ok then f.blocked = f.blocked + 1
    else missing = missing or probe.spec end
    f.entry_items = f.entry_items + n
  end
  f.stable_ticks = f.blocked == f.inlets and f.stable_ticks + 1 or 0
  if f.stable_ticks >= cfg.prefill_stable_ticks then return true end
  if elapsed < cfg.prefill_timeout_ticks then return false end

  f.timed_out = true
  local detail = missing and (" (" .. missing.name .. " at " .. missing.x .. "," .. missing.y .. ")") or ""
  table.insert(run.failure_reasons, "input belt prefill timed out: " .. f.blocked .. "/" .. f.inlets
    .. " blocked for " .. f.stable_ticks .. " consecutive ticks" .. detail)
  return true
end

-- Count real items on the belts just before release. Stacked test
-- feeders have long belts of their own, outside the production design.
-- Chest, loader, inserter and machine inventories do not count here.
function prefill.stock(run, sandbox)
  local counts = {}
  local surf = game.surfaces[run.surface_name]
  for _,e in pairs(surf.find_entities_filtered{type={"transport-belt","underground-belt","splitter"}}) do
    local x, y = math.floor(e.position.x) - run.dx, math.floor(e.position.y) - run.dy
    if not sandbox[x .. "," .. y] then
      for i=1,e.get_max_transport_line_index() do
        for _,stack in pairs(e.get_transport_line(i).get_contents()) do
          local key = stack.name .. "@" .. (stack.quality or "normal")
          counts[key] = (counts[key] or 0) + stack.count
        end
      end
    end
  end
  run.prefill.belt_items = counts
end

-- Clear only our script flag. A machine can still be disabled by its
-- circuit. Never start a timed-out case or count work before release.
function prefill.release(run, surf)
  local f = run.prefill
  local deferred = run.pending.deferred
  local machines = deferred and surf.find_entities_filtered{type={"assembling-machine","furnace"}}
    or run.pending.stopped
  for _,e in ipairs(machines) do
    if e.valid then
      f.completed = f.completed + e.products_finished
      if not f.timed_out then
        -- On a deferred build the mod's revive handler owns this flag.
        if not deferred then e.disabled_by_script = false end
        if not e.disabled_by_script then f.resumed = f.resumed + 1 end
      end
    end
  end
  run.pending = nil
  if f.completed ~= 0 or (not f.timed_out and f.resumed ~= f.machines) then
    table.insert(run.failure_reasons, "machine hold or release failed")
  end
end

return prefill
