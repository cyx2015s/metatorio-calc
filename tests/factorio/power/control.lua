-- Each pair gets its own electric network. No changes to global player settings.
local groups = {"assembling-machine-2","melec-limit","melec-zero","melec-base","melec-both"}
local receivers = require("receivers")
local phases = {"stock","melec-plus","efficiency-module","speed-module","restored"}
local warm, ticks = 180, 1200
local interval = warm + ticks
local function place(surface,name,x,y)
  return assert(surface.create_entity{name=name,position={x,y},force="player"},name)
end
local function init(now)
  local surface = game.create_surface("isolated-drain",{width=320,height=320,default_enable_all_autoplace_controls=false})
  surface.generate_with_lab_tiles = true
  surface.request_to_generate_chunks({0,0},5)
  surface.force_generate_chunk_requests()
  local rows = {}
  local function lane(name,working)
    local i = #rows
    local x,y = (i % 5)*40-80,math.floor(i/5)*40-100
    local cell = { label=name or "control", working=working }
    cell.pole = place(surface,"substation",x,y)
    cell.source = place(surface,"melec-source",x-4,y)
    cell.source.energy=150000000
    if name then
      cell.drill = name=="electric-mining-drill" or name=="melec-miner"
      cell.rare = string.find(name,"melec-rare",1,true) == 1
      local pos={x+(name=="rocket-silo" and 7.5 or 4.5),y+0.5}
      if cell.drill and working then
        assert(surface.create_entity{name="iron-ore",position=pos,amount=10000})
      end
      cell.machine = assert(surface.create_entity{name=name,position=pos,force="player",quality=cell.rare and "rare" or "normal"},name)
      local m=cell.machine
      if cell.drill then
        cell.out=assert(surface.create_entity{name="steel-chest",position=m.drop_position,force="player"})
      elseif name=="rocket-silo" then
        m.set_recipe("rocket-part")
        cell.feed={"processing-unit","low-density-structure","rocket-fuel"}
      elseif name=="electric-furnace" then
        cell.feed={"iron-ore"}
      else
        m.set_recipe("iron-gear-wheel")
        cell.feed={"iron-plate"}
      end
    end
    rows[i+1]=cell
  end
  if script.active_mods.quality then
    storage.receivers=receivers.setup(surface,place)
    for _,name in ipairs{"melec-rare","melec-rare12","melec-rare-global","melec-rare-off","electric-mining-drill","melec-miner","electric-furnace","rocket-silo"} do
      table.insert(groups,name)
    end
  end
  for _,name in ipairs(groups) do lane(name,false); lane(name,true) end
  lane(nil,false)
  storage.rows = rows
  storage.start = now
  storage.data = {warm=warm,ticks=ticks, mods=script.active_mods, records={}}
end
local function sample(cell,now)
  local m = cell.machine
  local s = { tick=now, source=cell.source.energy, load=(m and m.energy or 0),
      net=cell.source.electric_network_id, generation=cell.source.power_production }
  s.energy=s.source+s.load
  if m then
    assert(s.net and s.net == m.electric_network_id,"isolated network not connected")
    s.prototype_drain = m.prototype.electric_energy_source_prototype.drain
    s.quality=m.quality.name
    s.crafts = cell.drill and cell.out.get_item_count("iron-ore") or m.products_finished
    if cell.label=="rocket-silo" then s.crafts=m.rocket_parts end
    s.progress = cell.drill and m.mining_progress or m.crafting_progress
    s.status = m.status
    if not cell.drill then s.speed = m.crafting_speed end
    s.consumption = m.consumption_bonus
  end
  return s
end
script.on_event(defines.events.on_tick,function(event)
  if storage.done then return end
  local now=event.tick
  if not storage.rows then init(now) end
  local dt=now-storage.start
  if storage.receivers then
    if dt==warm then
      storage.data.receivers={first=receivers.sample(storage.receivers)}
    elseif dt==interval then
      storage.data.receivers.last=receivers.sample(storage.receivers)
      storage.receivers=nil
    end
  end
  local n=math.floor(dt/interval)+1
  local t=dt%interval
  local seen={}
  for _,cell in ipairs(storage.rows) do
    local m=cell.machine
    if t>warm or (t==0 and n>1) then
      local energy=cell.source.energy+(m and m.energy or 0)
      local step=cell.last-energy
      cell.step_min=math.min(cell.step_min,step)
      cell.step_max=math.max(cell.step_max,step)
      cell.last=energy
    end
    if t==0 and n>1 then
      local prev=cell.first
      local last=sample(cell,now)
      assert(not seen[last.net],"unintended common network")
      seen[last.net]=true
      local out={ phase=phases[n-1], label=cell.label, working=cell.working,
          first=prev,last=last, watts=(prev.energy-last.energy)*60/ticks,
          step_min=cell.step_min, step_max=cell.step_max }
      if m then out.units=last.crafts-prev.crafts+last.progress-prev.progress end
      table.insert(storage.data.records,out)
    end
    if n<=#phases then
      if t==0 and m then
        local modules=m.get_module_inventory()
        modules.clear()
        if n~=1 and n~=#phases then
          assert(modules.insert{name=phases[n],count=1}==1,"module did not fit")
        end
      end
      if m and cell.working and not cell.drill and t%20==0 then
        if cell.label~="rocket-silo" then m.get_output_inventory().clear() end
        local input=m.get_inventory(defines.inventory.crafter_input)
        for _,kind in ipairs(cell.feed) do
          local count = 40-input.get_item_count(kind)
          if count>0 then input.insert{name=kind, count=count} end
        end
      end
      if t==warm then
        cell.first=sample(cell,now)
        cell.step_min,cell.step_max=1e16,-1e16
        cell.last=cell.first.energy
      end
    end
  end
  if n>#phases then
    storage.done=true
    helpers.write_file("readings.json",helpers.table_to_json(storage.data),false)
  end
end)
