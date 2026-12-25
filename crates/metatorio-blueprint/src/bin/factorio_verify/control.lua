local cfg = require("blueprints_data")
local prefill = require("prefill")
local flow = require("dynamics")

local status_names = {}
for name, value in pairs(defines.entity_status) do
  status_names[value] = status_names[value] or name
end

local function status_name(st)
  return status_names[st] or tostring(st)
end

local function fulfill_proxies(surf)
  local fulfilled = 0
  local remaining = 0
  for _, proxy in pairs(surf.find_entities_filtered{name = "item-request-proxy"}) do
    local target = proxy.proxy_target
    if target and target.valid then
      local complete = true
      local plans = proxy.insert_plan
      if plans then
        for _, plan in pairs(plans) do
          local id = plan.id
          local item_name = id and id.name
          local item_qual = (id and id.quality) or "normal"
          if item_name and plan.items and plan.items.in_inventory then
            for _, slot in pairs(plan.items.in_inventory) do
              local inv = target.get_inventory(slot.inventory)
              if inv and inv.valid then
                local count = slot.count or 1
                local inserted = inv.insert({name = item_name, quality = item_qual, count = count})
                fulfilled = fulfilled + inserted
                if inserted ~= count then complete = false end
              else
                complete = false
              end
            end
          end
        end
      end
      -- A partially inserted request must remain a failed request. Validate
      -- the total independently against the Rust blueprint as well.
      if complete then proxy.destroy() end
    end
  end
  remaining = #surf.find_entities_filtered{name = "item-request-proxy"}
  return fulfilled, remaining
end

-- Factorio translates a blueprint when building it. Align the set of
-- physical drains with the design by translation only (rotation is fixed).
-- Turn off automatic disposal so each delivery is counted exactly once.
local function hook_drains(surf, case, reasons)
  local actual = {}
  local x0, y0, bx, by = math.huge, math.huge, math.huge, math.huge
  for _, chest in pairs(surf.find_entities_filtered{name = "infinity-chest"}) do
    if chest.remove_unfiltered_items then
      chest.remove_unfiltered_items = false
      local x, y = math.floor(chest.position.x), math.floor(chest.position.y)
      x0, y0 = math.min(x0,x), math.min(y0,y)
      actual[x .. "," .. y] = chest
    end
  end
  for _, pipe in pairs(surf.find_entities_filtered{name = "infinity-pipe"}) do
    local filter = pipe.get_infinity_pipe_filter()
    if filter and filter.mode == "at-most" then
      -- Clearing the infinity filter still voids unfiltered fluid. Replace
      -- only the sandbox receiver, on the same tile, with an ordinary pipe.
      local pos, force = pipe.position, pipe.force
      local x, y = math.floor(pos.x), math.floor(pos.y)
      x0, y0 = math.min(x0,x), math.min(y0,y)
      pipe.destroy()
      actual[x .. "," .. y] = surf.create_entity{name="pipe",position=pos,force=force}
    end
  end
  for _, d in ipairs(case.drains) do
    if not d.storage then bx, by = math.min(bx,d.x), math.min(by,d.y) end
  end
  -- When every product is boxed, there is no artificial sink to anchor
  -- the translation. Locate the group by prototype, but only accept and
  -- empty the exact destinations declared in the production layout.
  if bx == math.huge and case.drains[1] and case.drains[1].storage then
    local ref = case.drains[1]
    bx, by = ref.left, ref.top
    for _, bin in pairs(surf.find_entities_filtered{name=ref.storage}) do
      x0, y0 = math.min(x0, math.floor(bin.position.x)), math.min(y0, math.floor(bin.position.y))
    end
  end
  if x0 == math.huge or bx == math.huge then x0, y0, bx, by = 0, 0, 0, 0 end
  local drains, fluids = {}, {}
  local target_keys = {}
  for _, d in ipairs(case.drains) do
    local pos = (d.x - bx + x0) .. "," .. (d.y - by + y0)
    local chest
    if d.storage then
      chest = surf.find_entity(d.storage, {d.x - bx + x0 + 0.5, d.y - by + y0 + 0.5})
    else
      chest = actual[pos]
    end
    local key = d.name .. "@" .. d.quality
    local fluid = d.name:match("^fluid:(.+)$")
    if chest and (chest.name == "pipe") == (fluid ~= nil) then
      if not d.storage then actual[pos] = nil end
      if d.target then target_keys[key] = true end
      table.insert(drains, {chest=chest, fluid=fluid, key=key, report={
        x=d.x, y=d.y, name=d.name, quality=d.quality, target=d.target,
        w1=0, w2=0, sustain=0, wrong_items=0,
      }})
      if fluid then table.insert(fluids, drains[#drains]) end
    else
      table.insert(reasons, "missing drain " .. key .. " at (" .. d.x .. "," .. d.y .. ")")
    end
  end
  if next(actual) then table.insert(reasons, "undeclared physical drain") end
  for _, t in ipairs(case.targets) do
    local key = t.name .. "@" .. t.quality
    if not target_keys[key] then table.insert(reasons, "no target drain for " .. key) end
  end
  if not next(drains) then return drains, 0, 0, fluids end
  return drains, x0-bx, y0-by, fluids
end

-- Finite stock, inserted only during construction. Nothing added in on_tick
-- can supply a bootstrap input or be credited to a measured product.
local function seed_machines(surf, case, reasons, bootstrap)
  local reports = {}
  if not case.seeds or #case.seeds == 0 then return reports end
  local machines = surf.find_entities_filtered{type="assembling-machine"}
  for _, seed in ipairs(case.seeds) do
    local count, inserted = 0, 0
    for _, e in pairs(machines) do
      local recipe, quality = e.get_recipe()
      if recipe and recipe.name == seed.recipe and (quality and quality.name or "normal") == seed.recipe_quality
          and e.name == seed.machine and (e.quality and e.quality.name or "normal") == seed.machine_quality then
        count = count + 1
        local fluid = seed.name:match("^fluid:(.+)$")
        local added = 0
        if fluid then
          -- Only prime the input box. Filling the output or a shared pipe
          -- could let the seed itself reach the receiving terminal.
          for i=1,e.fluids_count do
            local filter = e.get_fluid_filter(i)
            -- 2.1 may group several matching physical ports into one
            -- storage. In that case the API returns an array of prototypes.
            local proto = e.get_fluid_box_prototype(i)
            local input = proto and proto.production_type == "input"
            if proto and not proto.production_type then
              input = #proto > 0
              for _, p in ipairs(proto) do input = input and p.production_type == "input" end
            end
            if filter and filter.name == fluid and input then
              local temp = filter.default_temperature
              for _, ing in pairs(recipe.ingredients) do
                if ing.type == "fluid" and ing.name == fluid then
                  temp = math.max(ing.minimum_temperature or temp, temp)
                  temp = math.min(ing.maximum_temperature or temp, temp)
                end
              end
              added = e.add_fluid(i, {name=fluid, amount=seed.per_machine, temperature=temp})
              break
            end
          end
        else
          local inv
          if seed.fuel then inv = e.get_fuel_inventory()
          else inv = e.get_inventory(defines.inventory.crafter_input) end
          added = inv and inv.insert{name=seed.name, quality=seed.quality, count=seed.per_machine} or 0
        end
        if added ~= seed.per_machine then
          table.insert(reasons, "incomplete initial stock of " .. seed.item .. " for " .. seed.recipe)
        end
        inserted = inserted + added
        for _, target in ipairs(case.targets) do
          if seed.name == target.name and seed.quality == target.quality then
            bootstrap[#bootstrap+1] = {machine=e, before=e.products_finished}
          end
        end
      end
    end
    if count ~= seed.machines then
      table.insert(reasons, "unexpected number of startup machines for " .. seed.recipe)
    end
    table.insert(reports, {recipe=seed.recipe, item=seed.item, fuel=seed.fuel, machines=count, inserted=inserted})
  end
  return reports
end

-- Optional limited-supply experiment. Keep the very same sandbox
-- blueprint. Disable automatic replenishment on the supply ports before
-- any belt moves. There is no stock injection into machines or belts.
local function hook_sources(surf, case, dx, dy, reasons)
  local ports = {}
  for _, src in ipairs(case.sources or {}) do
    src.supplied = 0
    local pos = {src.x + dx + 0.5, src.y + dy + 0.5}
    local e = surf.find_entity(src.temperature and "infinity-pipe" or "infinity-chest",pos)
    local ready = false
    if e then
      if src.temperature then
        local f = e.get_infinity_pipe_filter()
        if f and f.name == src.name then
          -- An unfiltered infinity pipe deletes incoming fluid. With a
          -- zero lower bound it behaves as a passive pipe, including
          -- when the machine requests less than the offered amount.
          e.set_infinity_pipe_filter{name=src.name,mode="at-least",percentage=0,temperature=src.temperature}
          e.clear_fluid_inside()
          local passive=e.get_infinity_pipe_filter()
          ready = passive and passive.mode=="at-least" and passive.percentage==0
        end
      else
        local f = e.get_infinity_container_filter(1)
        if f and f.name == src.name and (f.quality or "normal") == src.quality then
          e.set_infinity_container_filter(1,nil)
          e.get_inventory(defines.inventory.chest).clear()
          ready = not e.get_infinity_container_filter(1)
        end
      end
    end
    if ready then
      table.insert(ports, {entity=e, meter=src, due=0})
    else
      table.insert(reasons, "missing or uncontrolled inlet " .. src.resource .. " at (" .. src.x .. "," .. src.y .. ")")
    end
  end
  return ports
end

-- Release only the budget already accrued. The difference of two
-- cumulative floors preserves low fractional rates without round-up.
-- Backed-up inlets cannot save unused credit for a later burst.
local function refill(run, elapsed)
  for _, port in ipairs(run.feeders) do
    local m, e = port.meter, port.entity
    local due = m.rate_limit * elapsed / 60
    if not m.temperature then due = math.floor(due + 1e-9) end
    local quantity = due - port.due
    port.due = due
    if not e.valid then
      if not port.missing then
        table.insert(run.failure_reasons, "supply entity disappeared: " .. m.resource)
        port.missing = true
      end
    elseif quantity > 0 then
      if m.temperature then
        m.supplied = m.supplied + e.insert_fluid{name=m.name, amount=quantity, temperature=m.temperature}
      else
        local inv=e.get_inventory(defines.inventory.chest)
        -- Keep the test chest out of the buffer, particularly for eggs.
        local room = math.max(2,math.ceil(m.rate_limit)) - inv.get_item_count()
        if room > 0 then
          m.supplied = m.supplied + inv.insert{name=m.name, quality=m.quality, count=math.min(room,quantity)}
        end
      end
    end
  end
end

-- In a modded game, script_raised_revive can apply placement restrictions
-- and beacon overload immediately. Never silently revive with events off.
local function crafter(g)
  return g.ghost_type == "assembling-machine" or g.ghost_type == "furnace"
end

-- Some mods replace a machine synchronously in script_raised_revive.
-- Accept only the corresponding placed variant, never a deleted ghost
-- or a neighbouring machine. Keep both prototype names in diagnostics.
local function replacement(surf, run, original, pos, recipe, quality)
  local found = surf.find_entities_filtered{position=pos, type=original.type, force=run.force}
  if #found ~= 1 then return nil end
  local e = found[1]
  if e.position.x ~= pos.x or e.position.y ~= pos.y or e.quality ~= quality
     or e.get_recipe() ~= recipe then return nil end
  for _, item in pairs(original.items_to_place_this or {}) do
    for _, placed in pairs(e.prototype.items_to_place_this or {}) do
      if item.name == placed.name and item.count == placed.count then
        run.replaced[e.unit_number] = original.name
        return e
      end
    end
  end
end

local function revive_ghosts(surf, run, include)
  for pass = 1, 2 do
    local pending = surf.find_entities_filtered{type = "entity-ghost"}
    if #pending == 0 then break end
    for _, g in pairs(pending) do
      if g.valid and (not include or include(g)) then
        -- A mod may invalidate both handles inside the revive event.
        local name, pos = g.ghost_name, g.position
        local original, recipe, quality
        if cfg.modded and crafter(g) then
          original, recipe, quality = g.ghost_prototype, g.get_recipe(), g.quality
        end
        local _, ent = g.revive{raise_revive = cfg.modded == true}
        if original and recipe and not g.valid and not (ent and ent.valid) then
          ent = replacement(surf, run, original, pos, recipe, quality)
        end
        if ent and ent.valid then
          run.revived_entities = run.revived_entities + 1
        elseif pass == 2 or not g.valid then
          run.revive_failed = run.revive_failed + 1
          if #run.failure_reasons < 8 then
            table.insert(run.failure_reasons, "revive failed: " .. name .. " at (" .. pos.x .. "," .. pos.y .. ")")
          end
        end
      end
    end
  end
end

local function prepare_logistics(surf, run, case)
  -- A production arm with a ghost for a target can drop ingredients
  -- on the ground. Keep those arms as ghosts too. The stacked sandbox
  -- feeders, in contrast, need their own arms during prefill.
  revive_ghosts(surf, run, function(g) return not crafter(g) and g.ghost_type ~= "inserter" end)
  run.drain_chests, run.dx, run.dy, run.fluid_drains = hook_drains(surf, case, run.failure_reasons)
  revive_ghosts(surf, run, function(g)
    if g.ghost_type ~= "inserter" then return false end
    local x, y = math.floor(g.position.x) - run.dx, math.floor(g.position.y) - run.dy
    return case.sandbox_tiles[x .. "," .. y]
  end)
  local count = 0
  for _, g in pairs(surf.find_entities_filtered{type="entity-ghost"}) do
    if crafter(g) then count = count + 1 end
  end
  return count
end

local function start_factory(run, case)
  local surf = game.surfaces[run.surface_name]
  if cfg.modded then
    for _, e in pairs(surf.find_entities_filtered{type={"assembling-machine","furnace"}}) do
      if e.disabled_by_script and #run.failure_reasons < 8 then
        table.insert(run.failure_reasons, string.format("%s disabled by script at startup (%g,%g)",
          e.name, e.position.x - run.dx, e.position.y - run.dy))
      end
    end
  end
  run.start_tick = game.tick
  run.feeders = hook_sources(surf, case, run.dx, run.dy, run.failure_reasons)
  -- Put the declared stock into the loop once, just before the first
  -- production tick. Do not age the seed during the construction wait.
  run.bootstrap = {}
  run.seeds = seed_machines(surf, case, run.failure_reasons, run.bootstrap)
  if case.flow then
    flow.start(run, case.flow)
    if run.flow then flow.sample(run, 0, prefill.stock(run, case.sandbox_tiles)) end
  end
end

-- Lab tiles only relax collision checks. Mods can still select a
-- different machine or recipe set from the surface's runtime identity.
-- Use a fresh, real SE orbit per case so inventories and statistics
-- remain independent, even when several cases use the same force.
local function new_orbit(slug)
  local se = "space-exploration"
  assert(remote.interfaces[se], "se_orbit requires Space Exploration")
  local zones = remote.call(se, "get_zone_index", {})
  table.sort(zones, function(a, b) return a.index < b.index end)
  for _, zone in ipairs(zones) do
    if zone.type == "orbit" and not zone.surface_index then
      local key = {zone_index = zone.index}
      if not remote.call(se, "zone_get_surface", key) and remote.call(se, "get_zone_is_space", key) then
        local surf = remote.call(se, "zone_get_make_surface", key)
        log("Metatorio " .. slug .. " on SE orbit " .. zone.index .. " (" .. surf.name .. ")")
        return surf
      end
    end
  end
  error("no unused orbit for " .. slug)
end

-- The matrix gives absolute bonuses. Researching everything grants
-- only one level of an infinite technology. Apply whole levels on the
-- isolated force and verify the resulting engine values, including
-- secondary recipes granted by the same technology.
local function set_productivity(force, expected)
  local affected, levels = {}, {}
  for name, tech in pairs(force.technologies) do
    for _, effect in pairs(tech.prototype.effects or {}) do
      if effect.type == "change-recipe-productivity" then
        affected[effect.recipe] = true
        local target = expected[effect.recipe] or 0
        local n = target == 0 and 0 or math.floor(target / effect.change + 0.5)
        assert(not levels[name] or levels[name] == n, "inconsistent productivity levels for " .. name)
        levels[name] = n
      end
    end
  end
  for name, n in pairs(levels) do
    local tech = force.technologies[name]
    tech.researched = false
    local first, last = tech.prototype.level, tech.prototype.max_level
    assert(n >= 0 and n <= last - first + 1, "invalid productivity level for " .. name)
    if last > first then tech.level = math.min(last, first + n) end
    if first + n > last then tech.researched = true end
  end
  for recipe in pairs(expected) do affected[recipe] = true end
  for recipe in pairs(affected) do
    local actual = force.recipes[recipe].productivity_bonus
    local target = expected[recipe] or 0
    assert(math.abs(actual - target) < 1e-7, string.format(
      "productivity mismatch for %s (requested %.8g, game %.8g)", recipe, target, actual))
    if target ~= 0 then log("Metatorio productivity " .. recipe .. " = " .. actual) end
  end
end

local function init_all()
  -- Fixed recipes were solved without recipe productivity research.
  -- Keep the researched inserter bonuses and isolate them from the
  -- ordinary scenarios, even when both run on the same map.
  local ordinary = game.forces.player
  if not cfg.no_research_bonuses then ordinary.research_all_technologies() end
  if cfg.recipe_productivity then set_productivity(ordinary, cfg.recipe_productivity) end
  -- Some mods attach their initial state to the player force. Keep it
  -- for a fixed-only mod suite as well, unless two research sets coexist.
  local use_player = cfg.modded
  for _, case in ipairs(cfg.cases) do
    if not case.ignore_productivity then use_player = false end
  end
  local fixed
  local function case_force(case)
    if cfg.recipe_productivity or cfg.no_research_bonuses or not case.ignore_productivity then return ordinary end
    if not fixed then
      fixed = use_player and ordinary or game.create_force("metatorio-fixed")
      if not use_player then fixed.research_all_technologies() end
      for _, tech in pairs(fixed.technologies) do
        for _, effect in pairs(tech.prototype.effects or {}) do
          if effect.type == "change-recipe-productivity" then
            tech.researched = false
            break
          end
        end
      end
    end
    return fixed
  end
  storage.runs = {}
  storage.enabled_recipes = {}
  storage.initialized = true
  storage.placed_tick = game.tick
  storage.results = {}

  if cfg.lab_surface then
    local defaults = game.default_map_gen_settings
    assert(defaults.width == 50 and defaults.height == 50, "expected a 50x50 lab game")
  end
  for idx, case in ipairs(cfg.cases) do
    local force = case_force(case)
    local sname = "mv_" .. idx
    local half_w = math.max(96, math.ceil(case.bp_width / 2) + 64)
    local half_h = math.max(96, math.ceil(case.bp_height / 2) + 64)
    local mgs = {
      width = half_w * 2 + 64,
      height = half_h * 2 + 64,
      default_enable_all_autoplace_controls = false,
      autoplace_controls = {},
      cliff_settings = { name = "", richness = 0 },
      property_expression_names = {},
    }
    local surf = case.se_orbit and new_orbit(case.slug) or game.create_surface(sname, mgs)
    -- Setting existing tiles alone does not mark a surface as a lab.
    if cfg.lab_surface and not case.se_orbit then surf.generate_with_lab_tiles = true end
    surf.always_day = true

    local planet = not case.se_orbit and game.planets and game.planets[case.planet]
    if case.lab_properties then
      -- Fixed variants may require a named surface (e.g. zero gravity)
      -- even when no planet supports the recipe. Keep the test flooring.
      for prop, val in pairs(case.lab_properties) do surf.set_property(prop, val) end
    elseif planet and planet.prototype and planet.prototype.surface_properties then
      for prop, val in pairs(planet.prototype.surface_properties) do
        pcall(function() surf.set_property(prop, val) end)
      end
    end

    local chunk_r = math.ceil(math.max(half_w, half_h) / 32) + 1
    surf.request_to_generate_chunks({0, 0}, chunk_r)
    surf.force_generate_chunk_requests()
    if case.se_orbit then
      -- An orbit may contain neutral asteroids and ore. Replacing the
      -- floor alone leaves the rocks intact, blocking the entire stamp.
      -- Only clear the test pad of this newly allocated, unoccupied orbit.
      local pad = {{-half_w, -half_h}, {half_w + 1, half_h + 1}}
      for _, object in pairs(surf.find_entities_filtered{area=pad, force="neutral", type={"simple-entity","resource","cliff","tree"}}) do
        if object.valid then object.destroy{raise_destroy=true} end
      end
    end

    local tiles = {}
    local n = 0
    for y = -half_h, half_h do
      for x = -half_w, half_w do
        n = n + 1
        tiles[n] = { name = cfg.platform_tile or "lab-dark-1", position = {x, y} }
      end
    end
    surf.set_tiles(tiles, true, cfg.modded == true, cfg.modded == true, false)

    local inv = game.create_inventory(1)
    local stack = inv[1]
    local import_code = stack.import_stack(case.blueprint_string)
    local ghosts_created = 0
    local failure_reasons = {}

    if (import_code == 0 or import_code == 1) and stack.valid_for_read and stack.is_blueprint then
      local ghosts = stack.build_blueprint{
        surface = surf,
        force = force,
        position = {0, 0},
        direction = defines.direction.north,
        build_mode = defines.build_mode.normal,
        skip_fog_of_war = false,
      }
      ghosts_created = #ghosts
    else
      table.insert(failure_reasons, "import_stack failed with code " .. tostring(import_code))
    end
    inv.destroy()

    storage.runs[idx] = {
      force = force,
      slug = case.slug,
      surface_name = surf.name,
      import_code = import_code,
      expected_entities = case.expected_entities,
      construction = case.construction,
      underground_terminals = case.underground_terminals,
      ghosts_created = ghosts_created,
      revived_entities = 0,
      revive_failed = 0,
      proxies_fulfilled = 0,
      requested_modules = case.requested_modules,
      proxies_remaining = 0,
      sources = case.sources or {},
      seeds = {},
      targets = case.targets,
      failure_reasons = failure_reasons,
      w1_delivered = {},
      w2_delivered = {},
      sustain_delivered = {},
      samples = {},
      intermediates = case.intermediates, intermediate_counts = {},
      diagnostics = {},
      replaced = {},
      inputs = case.inputs or {},
      watch_items = case.watch_items, perishables = {},
      w0_crafted = {},
      w1_crafted = {},
      w2_crafted = {},
    }
    local run = storage.runs[idx]
    if cfg.enable_recipes then
      -- A furnace chooses its recipe only after accepting its first
      -- ingredient. Its ghost has no recipe to inspect. Enable exactly
      -- the planned recipes without granting any technology bonuses.
      for _, name in ipairs(case.recipes) do
        local recipe = force.recipes[name]
        if recipe and not recipe.enabled then
          recipe.enabled = true
          storage.enabled_recipes[name] = true
        end
        if storage.enabled_recipes[name] then run.enabled_recipe = name end
      end
    end
    local wait = cfg.prefill_timeout_ticks > 0 and #case.inlets > 0
    local deferred
    if wait and cfg.modded then
      deferred = prepare_logistics(surf, run, case)
    else
      revive_ghosts(surf, run)
      run.proxies_fulfilled, run.proxies_remaining = fulfill_proxies(surf)
      run.drain_chests, run.dx, run.dy, run.fluid_drains = hook_drains(surf, case, failure_reasons)
    end
    if wait then
      prefill.begin(run, surf, case.inlets, deferred)
    else
      start_factory(run, case)
    end
  end
end

-- Observe the production path only. Exclude the artificial source and
-- drain inventories, which may contain stock the factory never handled.
-- A sample is evidence for diagnosis, not a guarantee between samples.
local function observe_perishables(run, elapsed, records)
  if not run.watch_items then return end
  local totals = {}
  local function observe(record, ent, fraction)
    if not record or fraction > record.max_spoil_fraction then
      return {
        max_spoil_fraction = fraction,
        sample_tick = elapsed,
        carrier = ent.name,
        blueprint_x = ent.position.x - run.dx,
        blueprint_y = ent.position.y - run.dy,
      }
    end
    return record
  end
  local function sample(ent, stack, line)
    if not (stack and stack.valid_for_read and run.watch_items[stack.name]) then return end
    local key = stack.name .. "@" .. (stack.quality and stack.quality.name or "normal")
    totals[key] = (totals[key] or 0) + stack.count
    local fraction = stack.spoil_percent
    local old = records[key]
    local record = observe(old, ent, fraction)
    if record ~= old then
      record.peak_count = old and old.peak_count or 0
      record.by_carrier = old and old.by_carrier or {}
      records[key] = record
    end
    -- Transport line indices are local to the entity. Keep both sides
    -- and all splitter and underground segments distinct, even if the
    -- oldest sample overall was already found inside a machine.
    local group = line and (ent.type .. ":" .. line) or ent.type
    local peaks = record.by_carrier
    peaks[group] = observe(peaks[group], ent, fraction)
  end
  local function inventory(e, inv, line)
    if inv then
      for i = 1, #inv do sample(e, inv[i], line) end
    end
  end
  local surf = game.surfaces[run.surface_name]
  for _,e in pairs(surf.find_entities_filtered{type={
    "transport-belt", "splitter", "underground-belt", "inserter", "assembling-machine", "furnace",
  }}) do
    if e.type == "inserter" then
      sample(e, e.held_stack)
    elseif e.type == "assembling-machine" or e.type == "furnace" then
      inventory(e, e.get_inventory(defines.inventory.crafter_input))
      inventory(e, e.get_output_inventory())
      inventory(e, e.get_fuel_inventory())
    else
      for i = 1, e.get_max_transport_line_index() do
        inventory(e, e.get_transport_line(i), i)
      end
    end
  end
  for key, count in pairs(totals) do
    local record = records[key]
    record.peak_count = math.max(record.peak_count, count)
  end
end

local function snapshot_crafted(run)
  local targets = run.targets
  local stats = run.force.get_item_production_statistics(game.surfaces[run.surface_name])
  local out = {}
  for _, t in ipairs(targets) do
    local key = t.name .. "@" .. t.quality
    local fluid = t.name:match("^fluid:(.+)$")
    if fluid then
      local fluids = run.force.get_fluid_production_statistics(game.surfaces[run.surface_name])
      out[key] = fluids.get_input_count(fluid)
    else
      local ok, val = pcall(function()
        return stats.get_input_count({name = t.name, quality = t.quality})
      end)
      out[key] = ok and val or stats.get_input_count(t.name)
    end
  end
  local ok_all, all_in = pcall(function() return stats.input_counts end)
  if ok_all and all_in then
    for k, v in pairs(all_in) do
      out["__all__" .. tostring(k)] = v
    end
  end
  return out
end

local function record_delivery(run, d, bucket, key, amount)
  if key ~= d.key then
    d.report.contaminant = d.report.contaminant or key
    d.report.wrong_items = d.report.wrong_items + math.ceil(amount)
    return
  end
  if not d.report.first_delivery_tick then
    d.report.first_delivery_tick = game.tick - run.start_tick
  end
  if bucket then
    local window = bucket == run.w1_delivered and "w1"
      or bucket == run.w2_delivered and "w2" or "sustain"
    d.report[window] = d.report[window] + amount
    if d.report.target then bucket[key] = (bucket[key] or 0) + amount end
  end
end

-- A terminal backed by a single 100-unit pipe would silently cap exports at
-- 200/s if emptied every 30 ticks. Keep the sink open during both warmup
-- and measurement. Item chests can accumulate multiple stacks between reads.
local function drain_and_record(run, bucket, include_items)
  for _, d in ipairs(include_items and run.drain_chests or run.fluid_drains) do
    local chest = d.chest
    if chest and chest.valid then
      if d.fluid then
        -- Remove only from the segment attached to the physical receiver.
        -- A shared output has a one-way pump upstream of this segment.
        local f = chest.remove_fluid_segment_fluid(1, 1e9)
        if f and f.amount > 0 then
          d.report.min_temperature = math.min(d.report.min_temperature or f.temperature, f.temperature)
          d.report.max_temperature = math.max(d.report.max_temperature or f.temperature, f.temperature)
          record_delivery(run, d, bucket, "fluid:" .. f.name .. "@normal", f.amount)
        end
      else
        local inv = chest.get_inventory(defines.inventory.chest)
        if inv and not inv.is_empty() then
          for _, item in ipairs(inv.get_contents()) do
            record_delivery(run, d, bucket, item.name .. "@" .. (item.quality or "normal"), item.count)
          end
          inv.clear()
        end
      end
    end
  end
end

local function underground_partner(ent)
  if ent.type == "underground-belt" then
    local other = ent.underground_belt_neighbour
    return other and other.valid
  end
  for _, conn in pairs(ent.get_fluid_box_pipe_connections(1)) do
    if conn.connection_type == "underground" and conn.target and conn.target.valid then
      return true
    end
  end
  return false
end

-- Report shortages only while a machine is actually waiting for ingredients.
-- A full output or a running machine can also have an empty input inventory.
-- Ask the engine which physical connections are active for this recipe.
-- A single storage can use multiple prototype boxes. Checking only pipe
-- pairings missed the unconnected gas inlet on a three-inlet machine.
local function inspect_fluid_ports(ent, recipe, reasons)
  local errors = 0
  for i = 1, ent.fluids_count do
    local filter = ent.get_fluid_filter(i)
    if filter then
      local neighbours = ent.get_fluid_box_neighbours(i)
      local problem = nil
      if not next(neighbours) then
        problem = "unconnected"
      else
        for _, n in pairs(neighbours) do
          if n.entity.has_fluid_segment(n.index) then
            local actual = n.entity.get_fluid_segment_fluid(n.index)
            if actual and actual.name ~= filter.name then
              problem = "connected to " .. actual.name
              break
            end
          end
        end
      end
      if problem then
        errors = errors + 1
        if #reasons < 8 then
          table.insert(reasons, string.format("%s@(%g,%g) fluid storage %d (%s) %s",
            recipe.name, ent.position.x, ent.position.y, i, filter.name, problem))
        end
      end
    end
  end
  return errors
end

local function missing_ingredients(ent, recipe)
  local missing, have = {}, {}
  local inv = ent.get_inventory(defines.inventory.crafter_input)
  if inv and inv.valid then
    for _, c in ipairs(inv.get_contents()) do
      have[c.name] = (have[c.name] or 0) + c.count
    end
  end
  for _, ing in ipairs(recipe.ingredients) do
    local fluid = ing.type == "fluid"
    local n = fluid and ent.get_fluid_count(ing.name) or (have[ing.name] or 0)
    if n < ing.amount then missing[(fluid and "fluid:" or "") .. ing.name] = n end
  end
  return missing
end

-- Read-only samples. The first completed craft is bracketed to 60 ticks,
-- while the inventory and per-window deltas use the exact gate boundaries.
local function observe_startup(run, elapsed)
  if not run.monitored then
    run.monitored = game.surfaces[run.surface_name].find_entities_filtered{type={"assembling-machine","furnace"}}
    for i, ent in ipairs(run.monitored) do
      run.diagnostics[i] = {
        x=ent.position.x, y=ent.position.y, machine=ent.name, recipe=ent.name,
        blueprint_machine=run.replaced[ent.unit_number],
        blueprint_x=ent.position.x - run.dx, blueprint_y=ent.position.y - run.dy,
        crafted=0, observed=0, statuses={}, status_ticks={}, shortages={}, input_inventory={},
      }
    end
  end
  for i, ent in ipairs(run.monitored) do
    local d = run.diagnostics[i]
    if not d.first_craft_tick and ent.valid and ent.products_finished > 0 then
      d.first_craft_tick = elapsed
    end
    if not d.first_fuel_tick and ent.valid and ent.burner then
      local burning = ent.burner.currently_burning
      if burning then
        d.first_fuel_tick = elapsed
        d.first_fuel = burning.name.name .. "@" .. (burning.quality and burning.quality.name or "normal")
      end
    end
  end
end

-- Cumulative force statistics for the surface. Do not reset these counters
-- or touch the inventories. The first checkpoint is the end of warmup.
local function sample_intermediates(run, elapsed)
  if not run.intermediates then return end
  local stats = run.force.get_item_production_statistics(game.surfaces[run.surface_name])
  local counts = {}
  for _,m in ipairs(run.intermediates) do
    local item = {name=m.name, quality=m.quality}
    counts[m.key] = {stats.get_input_count(item), stats.get_output_count(item)}
  end
  table.insert(run.intermediate_counts, {active_tick=elapsed, counts=counts})
end

-- Subtract local production if a recipe also returns an import. Transfers
-- into inventories and stock on input belts are outside the recipe counts.
local function sample_inputs(run, elapsed, start, w1_end, w2_end)
  local surf, force = game.surfaces[run.surface_name], run.force
  local items = force.get_item_production_statistics(surf)
  local fluids = force.get_fluid_production_statistics(surf)
  for _, m in ipairs(run.inputs) do
    local stats = m.fluid and fluids or items
    local key = m.fluid and m.name or {name=m.name, quality=m.quality}
    local net = stats.get_output_count(key) - stats.get_input_count(key)
    if elapsed == start then
      m.expected_rate = m.rate
      m.net_use_warmup = net
    elseif elapsed == w1_end then
      m.net_use_w1_rate = (net - m.last_net) * 60 / cfg.window_ticks
    elseif elapsed == w2_end then
      m.net_use_w2_rate = (net - m.last_net) * 60 / cfg.window_ticks
    else
      m.net_use_sustain_rate = (net - m.last_net) * 60 / cfg.sustain_ticks
    end
    m.last_net = net
  end
end

local function sample_machines(run, elapsed, first, w1_end, w2_end, finish)
  for i, ent in ipairs(run.monitored) do
    if ent.valid then
      local d = run.diagnostics[i]
      if first then d.start_products = ent.products_finished end
      local rec = ent.get_recipe()
      if rec then d.recipe = rec.name end
      d.crafted = ent.products_finished - d.start_products
      if elapsed == w1_end then d.crafted_w1 = d.crafted end
      if elapsed == w2_end then d.crafted_w2 = d.crafted - d.crafted_w1 end
      if elapsed == finish then
        d.crafted_sustain = d.crafted - d.crafted_w1 - d.crafted_w2
        local inv = ent.get_inventory(defines.inventory.crafter_input)
        if inv then
          for _, stack in ipairs(inv.get_contents()) do
            local key = stack.name .. "@" .. (stack.quality or "normal")
            d.input_inventory[key] = (d.input_inventory[key] or 0) + stack.count
          end
        end
      end
      if not first then
        local status = status_name(ent.status)
        d.observed = d.observed + 1
        d.statuses[status] = (d.statuses[status] or 0) + 1
        local ticks = d.status_ticks[status]
        if ticks then ticks[2] = elapsed
        else d.status_ticks[status] = {elapsed, elapsed} end
        if rec and (status == "item_ingredient_shortage" or status == "fluid_ingredient_shortage"
            or status == "no_ingredients") then
          for k in pairs(missing_ingredients(ent,rec)) do
            d.shortages[k] = (d.shortages[k] or 0) + 1
          end
        end
      end
    elseif not run.disappeared then
      table.insert(run.failure_reasons, "monitored machine disappeared")
      run.disappeared = true
    end
  end
end

-- Optional tick-by-tick hand deltas, without introducing any circuit,
-- proxy entity or script inventory into the production path. Count
-- incoming items at drop and outgoing items when picked up. Direct drops
-- from furnaces and all fluids deliberately have no arm measurement.
local function trace_inserters(run, baseline, second)
  if baseline then
    local by_unit = {}
    for i, ent in ipairs(run.monitored) do
      if ent.valid then by_unit[ent.unit_number] = run.diagnostics[i] end
    end
    local function register(machine, role)
      local d = machine and by_unit[machine.unit_number]
      if not d then return nil end
      d.arm_flow = d.arm_flow or {inputs=0,outputs=0,in_w1={},in_w2={},out_w1={},out_w2={}}
      d.arm_flow[role] = d.arm_flow[role] + 1
      return d.arm_flow
    end
    run.arms = {}
    for _, arm in pairs(game.surfaces[run.surface_name].find_entities_filtered{type="inserter"}) do
      -- A single hand can leave one machine and feed another. Its pickup
      -- and drop may occur in different measurement windows.
      local incoming = register(arm.drop_target, "inputs")
      local outgoing = register(arm.pickup_target, "outputs")
      if incoming or outgoing then
        table.insert(run.arms,{entity=arm, incoming=incoming, outgoing=outgoing, count=0})
      end
    end
    if #run.arms == 0 then table.insert(run.failure_reasons,"no machine inserters to trace") end
  end
  for _, link in ipairs(run.arms) do
    local held = link.entity.held_stack
    local n = held.valid_for_read and held.count or 0
    if n ~= link.count then
      local key = n > 0 and (held.name .. "@" .. (held.quality and held.quality.name or "normal")) or nil
      if not baseline then
        local before = key == link.key and math.min(n,link.count) or 0
        if link.incoming and link.count > before then
          local bucket = second and link.incoming.in_w2 or link.incoming.in_w1
          bucket[link.key] = (bucket[link.key] or 0) + (link.count - before)
        end
        if link.outgoing and n > before then
          local bucket = second and link.outgoing.out_w2 or link.outgoing.out_w1
          bucket[key] = (bucket[key] or 0) + (n - before)
        end
      end
      link.count, link.key = n, key
    end
  end
end

-- Query live cells after electric buffers have charged. Sandbox interfaces
-- are not part of the production blueprint or its construction obligation.
local function inspect_construction(run, surf)
  local c = run.construction
  if not c then return nil end
  local stats = {stations=0, checked=0, uncovered=0, networks=0}
  local ids = {}
  for _, station in pairs(surf.find_entities_filtered{name=c.name, force=run.force}) do
    local cell = station.logistic_cell
    if cell and cell.transmitting and cell.logistic_network then
      local id = cell.logistic_network.network_id
      stats.stations = stats.stations + 1
      if not ids[id] then
        stats.networks = stats.networks + 1
        ids[id] = true
      end
    end
  end
  for _, r in ipairs(c.rects) do
    for x = r[1], r[1]+r[3]-1 do
      for y = r[2], r[2]+r[4]-1 do
        local pos = {x+run.dx+0.5, y+run.dy+0.5}
        local found = false
        for _, n in pairs(surf.find_logistic_networks_by_construction_area(pos, run.force)) do
          if ids[n.network_id] then found = true break end
        end
        stats.checked = stats.checked + 1
        if not found then stats.uncovered = stats.uncovered + 1 end
      end
    end
  end
  return stats
end

local function finalize_run(run)
  local window_secs = cfg.window_ticks / 60.0
  local surf = game.surfaces[run.surface_name]
  local no_power_count = 0
  local unpaired_undergrounds = 0
  local stops = {}
  for key,direction in pairs(run.underground_terminals or {}) do stops[key] = direction end
  local fluid_mixed_or_error = 0
  local fluid_port_errors = 0
  local machine_statuses = {}
  local recipe_statuses = {}
  local starved_details = {}
  local reasons = {}
  for _, r in ipairs(run.failure_reasons) do table.insert(reasons, r) end

  if run.hatched_units then
    table.insert(reasons, "unexpected units on blank surface (egg spoilage), first observed at tick " ..
      run.first_hatch_tick .. ", peak " .. run.hatched_units)
  end
  if run.revived_entities ~= run.expected_entities then
    table.insert(reasons, "revived " .. run.revived_entities .. " != expected " .. run.expected_entities)
  end
  if run.revive_failed > 0 then
    table.insert(reasons, "revive_failed=" .. run.revive_failed)
  end
  if run.proxies_remaining > 0 then
    table.insert(reasons, "proxies_remaining=" .. run.proxies_remaining)
  end

  if run.proxies_fulfilled ~= run.requested_modules then
    table.insert(reasons, "inserted modules " .. run.proxies_fulfilled .. "/" .. run.requested_modules)
  end
  local drain_reports = {}
  for _, d in ipairs(run.drain_chests) do
    table.insert(drain_reports, d.report)
    if not d.chest.valid or d.report.wrong_items > 0 then
      table.insert(reasons, "invalid or contaminated drain " .. d.key .. " at (" .. d.report.x .. "," .. d.report.y .. "), wrong items=" .. d.report.wrong_items .. " (" .. (d.report.contaminant or "unknown") .. ")")
    end
  end
  local probe_errors = {}
  local function probe_failed(api, err)
    if not probe_errors[api] then
      probe_errors[api] = true
      table.insert(reasons, api .. " inspection unavailable: " .. tostring(err))
    end
  end
  for _, ent in pairs(surf.find_entities()) do
    if ent.valid then
      local st = ent.status
      if st == defines.entity_status.no_power or st == defines.entity_status.low_power then
        no_power_count = no_power_count + 1
      end
      if ent.type == "assembling-machine" or ent.type == "furnace" then
        local sn = status_name(st)
        if cfg.modded and ent.disabled_by_script and #reasons < 8 then
          table.insert(reasons, string.format("%s disabled by script at finish (%g,%g)",
            ent.name, ent.position.x - run.dx, ent.position.y - run.dy))
        end
        machine_statuses[sn] = (machine_statuses[sn] or 0) + 1
        local r = ent.get_recipe()
        if r and ent.fluids_count > 0 then
          local ok, issues = pcall(inspect_fluid_ports, ent, r, reasons)
          if ok then fluid_port_errors = fluid_port_errors + issues
          else probe_failed("recipe fluid storage", issues) end
        end
        local rname = (r and r.name) or ent.name
        if not recipe_statuses[rname] then recipe_statuses[rname] = {} end
        recipe_statuses[rname][sn] = (recipe_statuses[rname][sn] or 0) + 1
        if sn ~= "working" and #starved_details < 10 then
          local extra = ""
          if r and (sn == "item_ingredient_shortage" or sn == "fluid_ingredient_shortage"
              or sn == "no_ingredients") then
            local parts = {}
            for name, count in pairs(missing_ingredients(ent, r)) do
              table.insert(parts, name .. "=" .. string.format("%.1f",count))
            end
            table.sort(parts)
            if #parts > 0 then extra = " missing[" .. table.concat(parts, ",") .. "]" end
          elseif sn == "full_output" or sn == "waiting_for_space_in_destination" then
            local out = ent.get_output_inventory()
            local parts = {}
            for _, item in pairs(out and out.get_contents() or {}) do
              table.insert(parts, item.name .. "=" .. item.count)
            end
            table.sort(parts)
            if #parts > 0 then extra = " blocked[" .. table.concat(parts, ",") .. "]" end
          end
          table.insert(starved_details, rname .. "(" .. sn .. ")@" .. string.format("(%.1f,%.1f)", ent.position.x, ent.position.y) .. extra)
        end
      end
      if ent.type == "underground-belt" or ent.type == "pipe-to-ground" then
        local ok, paired = pcall(underground_partner, ent)
        local key = string.format("%d,%d", math.floor(ent.position.x - run.dx), math.floor(ent.position.y - run.dy))
        if not ok then
          probe_failed(ent.type, paired)
        elseif ent.type == "underground-belt" and stops[key] ~= nil then
          -- The engine may auto-connect a pair of loose hoods. Check the
          -- actual type and direction as well as the absence of a tunnel.
          if paired or ent.belt_to_ground_type ~= "input" or ent.direction ~= stops[key] then
            table.insert(reasons, "underground pickup changed at " .. key)
          end
          stops[key] = nil
        elseif not paired then
          if ent.type == "underground-belt" then
            unpaired_undergrounds = unpaired_undergrounds + 1
          else
            fluid_mixed_or_error = fluid_mixed_or_error + 1
          end
          if #reasons < 8 then
            table.insert(reasons,string.format("unpaired %s at (%.1f,%.1f)",ent.name,ent.position.x,ent.position.y))
          end
        end
      end
    end
  end
  if fluid_port_errors > 0 then
    table.insert(reasons, "invalid_machine_fluid_ports=" .. fluid_port_errors)
  end
  if fluid_mixed_or_error > 0 then
    table.insert(reasons, "unpaired_underground_pipes=" .. fluid_mixed_or_error)
  end
  if no_power_count > 0 then
    table.insert(reasons, "no_power_count=" .. no_power_count)
  end
  for key in pairs(stops) do table.insert(reasons, "missing underground pickup at " .. key) end
  if unpaired_undergrounds > 0 then
    table.insert(reasons, "unpaired_undergrounds=" .. unpaired_undergrounds)
  end

  -- A timed-out prefill is a setup failure. Do not manufacture zeros for
  -- delivery windows or serialize uninitialized consumption measurements.
  local target_results = {}
  for _, t in ipairs(run.start_tick and run.targets or {}) do
    local key = t.name .. "@" .. t.quality
    local d1 = (run.w1_delivered[key] or 0) / window_secs
    local d2 = (run.w2_delivered[key] or 0) / window_secs
    local c1 = ((run.w1_crafted[key] or 0) - (run.w0_crafted[key] or 0)) / window_secs
    local c2 = ((run.w2_crafted[key] or 0) - (run.w1_crafted[key] or 0)) / window_secs
    local r1 = t.rate > 0 and (d1 / t.rate) or 1.0
    local r2 = t.rate > 0 and (d2 / t.rate) or 1.0
    local sustained, ratio
    if (cfg.sustain_ticks or 0) > 0 then
      sustained = (run.sustain_delivered[key] or 0) * 60 / cfg.sustain_ticks
      ratio = sustained / t.rate
      if ratio < cfg.min_ratio then
        table.insert(reasons, string.format("target %s sustained %.3f/%.3f/s (%.8g%% < %.8g%%)",
          t.name, sustained, t.rate, ratio * 100, cfg.min_ratio * 100))
      end
    end
    table.insert(target_results, {
      name = t.name,
      quality = t.quality,
      expected_rate = t.rate,
      delivered_w1_rate = d1,
      delivered_w2_rate = d2,
      crafted_w1_rate = c1,
      crafted_w2_rate = c2,
      ratio_w1 = r1,
      ratio_w2 = r2,
      delivered_sustain_rate = sustained,
      ratio_sustain = ratio,
    })
    if r1 < cfg.min_ratio then
      table.insert(reasons, string.format("target %s W1 %.3f/%.3f/s (%.8g%% < %.8g%%; crafted=%.3f/s)",
        t.name, d1, t.rate, r1 * 100.0, cfg.min_ratio * 100.0, c1))
    end
    if r2 < cfg.min_ratio then
      table.insert(reasons, string.format("target %s W2 %.3f/%.3f/s (%.8g%% < %.8g%%; crafted=%.3f/s)",
        t.name, d2, t.rate, r2 * 100.0, cfg.min_ratio * 100.0, c2))
    end
  end

  if #reasons > 0 then
    for k, v2 in pairs(run.w2_crafted) do
      if string.sub(k, 1, 7) == "__all__" then
        local nm = string.sub(k, 8)
        local v1 = run.w1_crafted[k] or 0
        local rate2 = (v2 - v1) / window_secs
        if rate2 > 0.001 then
          table.insert(starved_details, string.format("CRAFTED:%s=%.3f/s", nm, rate2))
        end
      end
    end
  end

  return {
    slug = run.slug,
    import_code = run.import_code,
    enabled_recipe = run.enabled_recipe,
    expected_entities = run.expected_entities,
    construction = inspect_construction(run, surf),
    ghosts_created = run.ghosts_created,
    revived_entities = run.revived_entities,
    revive_failed = run.revive_failed,
    requested_modules = run.requested_modules,
    proxies_fulfilled = run.proxies_fulfilled,
    drains = drain_reports,
    seeds = run.seeds,
    prefill = run.prefill,
    sources = run.start_tick and run.sources or {},
    diagnostics = run.diagnostics,
    receiver_checks = run.receiver_checks,
    inputs = cfg.diagnose and run.start_tick and run.inputs or {},
    sustain_samples = run.samples,
    intermediate_counts = run.intermediate_counts,
    flow_samples = run.flow and run.flow.frames or nil,
    flow_error = run.flow_error,
    storage_samples = run.storage_samples,
    belt_samples = run.belt_samples,
    proxies_remaining = run.proxies_remaining,
    drain_chests_hooked = #run.drain_chests,
    peak_unexpected_units = run.hatched_units or 0,
    perishables = run.perishables,
    first_unexpected_unit_tick = run.first_hatch_tick,
    no_power_count = no_power_count,
    unpaired_undergrounds = unpaired_undergrounds,
    fluid_mixed_or_error = fluid_mixed_or_error,
    fluid_port_errors = fluid_port_errors,
    machine_statuses = machine_statuses,
    recipe_statuses = recipe_statuses,
    starved_details = starved_details,
    targets = target_results,
    passed = (#reasons == 0),
    failure_reasons = reasons,
  }
end

-- Finite production buffers are neither delivery nor material sinks.
-- Preserve their positions and contents at each measurement boundary
-- so a persistent leak can be distinguished from startup residue.
local function sample_storage(run, elapsed)
  local surface = game.surfaces[run.surface_name]
  local chests = surface.find_entities_filtered{type="container"}
  local outlets = {}
  for _, d in ipairs(run.drain_chests) do
    if d.chest and d.chest.valid then outlets[d.chest.unit_number] = true end
  end
  for _,chest in pairs(chests) do
    if chest.name ~= "infinity-chest" and not outlets[chest.unit_number] then
      local inv = chest.get_inventory(defines.inventory.chest)
      if inv then
        local sample = {
          tick=elapsed, name=chest.name,
          x=chest.position.x-run.dx, y=chest.position.y-run.dy,
          slots=#inv, occupied=0, items={},
        }
        for i=1,#inv do
          local item = inv[i]
          if item.valid_for_read then
            local key = item.name .. "@" .. (item.quality and item.quality.name or "normal")
            sample.items[key] = (sample.items[key] or 0) + item.count
            sample.occupied = sample.occupied + 1
          end
        end
        run.storage_samples = run.storage_samples or {}
        table.insert(run.storage_samples, sample)
      end
    end
  end
end

local function check_hatches(run, elapsed, before_start)
  local n = game.surfaces[run.surface_name].count_entities_filtered{type="unit"}
  if n == 0 then return end
  if before_start then
    local f = run.prefill
    f.peak_unexpected_units = math.max(f.peak_unexpected_units, n)
    f.first_unexpected_unit_tick = f.first_unexpected_unit_tick or elapsed
  end
  run.first_hatch_tick = run.first_hatch_tick or (before_start and 0 or elapsed)
  run.hatched_units = math.max(run.hatched_units or 0, n)
end

local w1_start = cfg.warmup_ticks
local w1_end = w1_start + cfg.window_ticks
local w2_end = w1_end + cfg.window_ticks
local finish = w2_end + (cfg.sustain_ticks or 0)

-- Only rerated production rows are checked. Use the actual recipe's
-- ingredient amounts and cycle time, independent of the planner's curve.
local function sample_receivers(run, receivers)
  local surf = game.surfaces[run.surface_name]
  run.receiver_checks = run.receiver_checks or {}
  for i, t in ipairs(receivers) do
    local e = surf.find_entity({name=t.machine,quality=t.quality}, {t.x + run.dx, t.y + run.dy})
    if not e or e.beacons_count ~= t.coverage then
      table.insert(run.failure_reasons, "receiver " .. t.branch .. " missing or wrong coverage")
    end
    if e then
      local r = run.receiver_checks[i]
      if not r then
        r = {branch=t.branch, ordinal=t.ordinal, coverage=e.beacons_count, min_speed=e.crafting_speed, samples=0}
        run.receiver_checks[i] = r
        if t.modes then
          r.mode_ticks = run.shared[i].seen
          r.required_speed = 0
          for name, mode in pairs(t.modes) do
            local recipe = e.force.recipes[name]
            if not recipe or #recipe.ingredients ~= 1 or recipe.ingredients[1].name ~= mode.item
                or recipe.ingredients[1].amount ~= 1 then
              table.insert(run.failure_reasons, "incompatible furnace recipe " .. name)
            else
              r.required_speed = r.required_speed + mode.rate * recipe.energy
            end
          end
        elseif t.input then
          local recipe, amount = e.force.recipes[t.recipe] or prototypes.recipe[t.recipe], 0
          for _, ingredient in pairs(recipe and recipe.ingredients or {}) do
            if ingredient.type == t.kind and ingredient.name == t.input then
              amount = amount + ingredient.amount
            end
          end
          if amount > 0 then r.required_speed = t.rate * recipe.energy / amount end
        end
      end
      local actual = e.get_recipe()
      if actual and actual.name ~= t.recipe and not (t.modes and t.modes[actual.name]) then
        table.insert(run.failure_reasons, "receiver " .. t.branch .. " has recipe " .. actual.name)
      end
      r.samples = r.samples + 1
      r.min_speed = math.min(r.min_speed, e.crafting_speed)
    end
  end
end

-- Read the live selected recipe. Tick counts include waiting and are
-- deliberately kept separate from item throughput and duty.
local function observe_modes(run, receivers)
  if not run.shared then
    run.shared = {}
    local surf = game.surfaces[run.surface_name]
    for i, t in ipairs(receivers) do
      if t.modes then
        local e = surf.find_entity({name=t.machine,quality=t.quality}, {t.x + run.dx, t.y + run.dy})
        local seen = {}
        for name in pairs(t.modes) do seen[name] = 0 end
        run.shared[i] = {entity=e, seen=seen}
      end
    end
  end
  for i, p in pairs(run.shared) do
    if p.entity and p.entity.valid then
      local actual = p.entity.get_recipe()
      if actual then
        local name = actual.name
        if not p.seen[name] then
          table.insert(run.failure_reasons, "unexpected recipe at shared furnace " .. receivers[i].branch .. " " .. name)
        end
        p.seen[name] = (p.seen[name] or 0) + 1
      end
    end
  end
end

local function measure(run, elapsed, case)
  if case.shared_furnaces then observe_modes(run, case.receivers) end
  local boundary = elapsed == w1_start or elapsed == w1_end or elapsed == w2_end or elapsed == finish
  local belt_items
  if run.flow then
    flow.advance(run)
    if run.flow and (boundary or elapsed % case.flow.step == 0) then
      belt_items = prefill.stock(run, case.sandbox_tiles)
      flow.sample(run, elapsed, belt_items)
    end
  end
  if boundary and case.receivers then sample_receivers(run, case.receivers) end
  if #run.feeders > 0 and (elapsed % 12 == 0 or elapsed == finish) then
    refill(run, elapsed)
  end
  if elapsed % 600 == 0 or elapsed == finish then
    check_hatches(run, elapsed, false)
  end
  if cfg.diagnose then
    if elapsed % 1800 == 0 or elapsed == finish then
      observe_perishables(run, elapsed, run.perishables)
    end
    if elapsed == 1 or elapsed % 60 == 0 or elapsed == finish then
      observe_startup(run, elapsed)
    end
    if elapsed >= w1_start then
      if boundary then sample_inputs(run, elapsed, w1_start, w1_end, w2_end) end
      if boundary or (elapsed > w2_end and (elapsed - w2_end) % cfg.window_ticks == 0) then
        sample_intermediates(run, elapsed)
        sample_storage(run, elapsed)
        run.belt_samples = run.belt_samples or {}
        table.insert(run.belt_samples, {
          tick=elapsed, items=belt_items or prefill.stock(run, case.sandbox_tiles),
        })
      end
      -- One rotating sample per block plus the exact production counters.
      -- The Rust verifier supplies the same schedule it checks after the run.
      local offset = elapsed - w1_start - 1
      local n = #cfg.status_phases
      local phase = cfg.status_phases[math.floor(offset / n) % n + 1]
      if boundary or offset % n == phase then
        sample_machines(run, elapsed, elapsed == w1_start, w1_end, w2_end, finish)
      end
      if cfg.trace_inserters and elapsed <= w2_end then
        trace_inserters(run, elapsed == w1_start, elapsed > w1_end)
      end
    end
  end

  if elapsed < w1_start then
    drain_and_record(run, nil, elapsed % 15 == 0)
  elseif elapsed == w1_start then
    -- The measured product may itself be the catalyst. Its one input
    -- batch must have been consumed before resetting the drain counters.
    for _, seed in ipairs(run.bootstrap) do
      if not seed.machine.valid or seed.machine.products_finished <= seed.before then
        table.insert(run.failure_reasons, "starter batch still unconsumed after warmup")
      end
    end
    drain_and_record(run, nil, true)
    run.w0_crafted = snapshot_crafted(run)
  elseif elapsed <= w1_end then
    drain_and_record(run, run.w1_delivered, elapsed % 15 == 0 or elapsed == w1_end)
    if elapsed == w1_end then
      run.w1_crafted = snapshot_crafted(run)
    end
  elseif elapsed <= w2_end then
    drain_and_record(run, run.w2_delivered, elapsed % 15 == 0 or elapsed == w2_end)
    if elapsed == w2_end then
      run.w2_crafted = snapshot_crafted(run)
    end
  else
    local sample = (elapsed - w2_end) % cfg.window_ticks == 0 or elapsed == finish
    drain_and_record(run, run.sustain_delivered, elapsed % 15 == 0 or sample)
    if sample then
      local counts = {}
      for _, t in ipairs(run.targets) do
        local key = t.name .. "@" .. t.quality
        counts[key] = run.sustain_delivered[key] or 0
      end
      table.insert(run.samples, {ticks=elapsed - w2_end, cumulative=counts})
    end
  end
end

-- Each surface gets its own clock. A long input belt in another test
-- cannot age the eggs here, extend a gate or alter its final snapshot.
script.on_event(defines.events.on_tick, function(event)
  if storage.done then return end
  if not storage.initialized then
    init_all()
    return
  end
  local complete = true
  for i,run in ipairs(storage.runs) do
    if not storage.results[i] then
      if run.pending then
        local waiting = event.tick - storage.placed_tick
        local ready = prefill.finished(run, waiting, cfg)
        if ready or waiting % 600 == 0 then
          check_hatches(run, waiting, true)
          observe_perishables(run, waiting, run.prefill.perishables)
        end
        if ready then
          local surf = game.surfaces[run.surface_name]
          if not run.prefill.timed_out then
            run.prefill.belt_items = prefill.stock(run, cfg.cases[i].sandbox_tiles)
            if run.pending.deferred then
              revive_ghosts(surf, run, crafter)
              revive_ghosts(surf, run, function(g) return g.ghost_type == "inserter" end)
              run.proxies_fulfilled, run.proxies_remaining = fulfill_proxies(surf)
            end
          end
          prefill.release(run, surf)
          if run.prefill.timed_out then
            storage.results[i] = finalize_run(run)
          else
            start_factory(run, cfg.cases[i])
          end
        end
      else
        local elapsed = event.tick - run.start_tick
        measure(run, elapsed, cfg.cases[i])
        if elapsed == finish then storage.results[i] = finalize_run(run) end
      end
      if not storage.results[i] then complete = false end
    end
  end
  if complete then
    helpers.write_file("metatorio-verify-report.json", helpers.table_to_json(storage.results), false)
    storage.done = true
  end
end)
