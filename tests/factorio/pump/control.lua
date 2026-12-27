-- Each pump is alone on a separate surface, substation and electric network.
local warm,ticks=360,3600

local function lane(label,name,q,blocked)
  local s=game.create_surface(label,{width=128,height=128,default_enable_all_autoplace_controls=false})
  s.generate_with_lab_tiles=true
  s.request_to_generate_chunks({0,0},2)
  s.force_generate_chunk_requests()
  s.set_tiles({{name="deepwater",position={4,-1}},{name="deepwater",position={3,-1}},{name="deepwater",position={5,-1}}},false)
  local function place(kind,x,y,quality)
    return assert(s.create_entity{name=kind,position={x,y},force="player",quality=quality or "normal",direction=defines.direction.north},kind)
  end
  place("substation",0,0)
  local m=place(name,4.5,0.5,q)
  local source=place("pump-supply",-4,0)
  source.energy=150000000
  local electric=name~="offshore-pump"
  if electric then assert(source.electric_network_id==m.electric_network_id) end
  return {machine=m,out=place("pipe",4.5,1.5),source=source,electric=electric,working=not blocked,delivered=0}
end
local function sample(cell)
  local m=cell.machine
  local e=m.prototype.electric_energy_source_prototype
  return {
    energy=cell.source.energy + (cell.electric and m.energy or 0),
    load=cell.electric and m.energy or 0,
    source=cell.source.energy,
    generation=cell.source.power_production,
    nominal=m.prototype.get_pumping_speed(m.quality),
    drain=e and e.drain or 0,
    units=cell.delivered+m.get_fluid_count("water")+cell.out.get_fluid_count("water"),
    tile=m.surface.get_tile(4,-1).name,
    pollution=m.surface.pollution_statistics.get_input_count(m.name),
    status=m.status
  }
end
script.on_event(defines.events.on_tick,function(event)
  if storage.done then return end
  if not storage.rows then
    game.map_settings.pollution.enabled=true
    game.map_settings.pollution.ageing=0
    storage.start=event.tick
    storage.rows={}
    for name in pairs(prototypes.get_entity_filtered{{filter="type",type="offshore-pump"}}) do
      for _,q in ipairs{"normal","rare"} do
        for _,blocked in ipairs{false,true} do
          local label=name.."-"..q..(blocked and "-blocked" or "-working")
          storage.rows[label]=lane(label,name,q,blocked)
        end
      end
    end
  end
  local dt=event.tick-storage.start
  local out={}
  for label,c in pairs(storage.rows) do
    local m=c.machine
    if c.working then
      -- The pump needs a connected output. Remove water from the pipe,
      -- keeping the inventory delta of BOTH entities in the meter.
      local output=c.out.remove_fluid(1,100000)
      if output then
        assert(output.name=="water")
        c.delivered=c.delivered+output.amount
      end
    end
    if dt==warm then c.first=sample(c) end
    if dt==warm+ticks then
      out[label]={name=m.name,quality=m.quality.name,working=c.working,first=c.first,last=sample(c)}
    end
  end
  if dt==warm+ticks then
    helpers.write_file("pump.json",helpers.table_to_json({ticks=ticks,warm=warm,rows=out,mods=script.active_mods}),false)
    storage.done=true
  end
end)
