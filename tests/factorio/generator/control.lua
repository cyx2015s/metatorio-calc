local rows = require("cases").rows
local warm, ticks = 360, 3840

local function lane(label, r, quality)
  local surface = game.create_surface(label, {
    width=128, height=128, default_enable_all_autoplace_controls=false
  })
  surface.generate_with_lab_tiles = true
  surface.request_to_generate_chunks({0,0}, 2)
  surface.force_generate_chunk_requests()
  local function place(name, x, q)
    return assert(surface.create_entity{name=name, position={x,0}, force="player", quality=q or "normal"})
  end
  place("substation", 0)
  local g = place(r.name, 4.5, quality)
  local load = place("meter-load", -4)
  assert(g.electric_network_id == load.electric_network_id)
  return {g=g, load=load, temperature=r.temperature, fluid=r.fluid, fed=0, spent=r.spent, out=0}
end

local function sample(c)
  local fluid = assert(c.g.get_fluid(1))
  assert(fluid.name == c.fluid and math.abs(fluid.temperature - c.temperature) < 1e-5)
  return {
    fed=c.fed, remaining=fluid.amount, temperature=fluid.temperature, fluid=fluid.name,
    max=c.g.prototype.get_max_power_output(c.g.quality),
    cloud=c.g.surface.get_total_pollution(),
    output=c.out, outlet=c.outlet, spent_temperature=c.grade, buffer=c.g.energy, delivered=c.load.energy,
    pollution=c.g.surface.pollution_statistics.get_input_count(c.g.name)
  }
end

script.on_event(defines.events.on_tick, function(event)
  if storage.done then return end
  if not storage.cells then
    game.map_settings.pollution.enabled = true
    game.map_settings.pollution.ageing = 0
    storage.start = event.tick
    storage.cells, storage.pulses = {}, {}
    for _, r in ipairs(rows) do
      for _, q in ipairs{"normal","rare"} do
        local label = r.name.."-"..q
        storage.cells[label] = lane(label, r, q)
      end
    end
  end
  local dt = event.tick - storage.start
  local out = {}
  for label, c in pairs(storage.cells) do
    if c.spent then
      local spent = c.g.remove_fluid(2, 100)
      if spent then
        if c.outlet then
          assert(c.outlet == spent.name and c.grade == spent.temperature, label)
        end
        c.outlet, c.grade = spent.name, spent.temperature
        c.out = c.out + spent.amount
      end
    end
    -- Keep the inlet supplied. Meter actual insertions minus the inventory change.
    if c.g.get_fluid_count(c.fluid) < 100 then
      local fed = c.g.insert_fluid{name=c.fluid, amount=90, temperature=c.temperature}
      assert(fed > 0, label)
      c.fed = c.fed + fed
    end
    if label == "meter-burn-idle-normal" then
      local cloud = c.g.surface.get_total_pollution()
      if cloud - (c.previous or 0) > 1 then
        storage.pulses[#storage.pulses+1] = {tick=dt, delta=cloud - (c.previous or 0)}
      end
      c.previous = cloud
    end
    if dt == warm then c.first = sample(c) end
    if dt == warm + ticks then out[label] = {first=c.first, last=sample(c)} end
  end
  if dt == warm + ticks then
    helpers.write_file("generator.json", helpers.table_to_json({
      ticks=ticks, warm=warm, rows=out, mods=script.active_mods, pulses=storage.pulses
    }), false)
    storage.done = true
  end
end)
