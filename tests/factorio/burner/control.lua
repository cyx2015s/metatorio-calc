-- Isolate the electrical networks and pollution clouds. Sample differences
-- over a whole minute after the generator's internal buffer is full.
local function init(q,limited)
  local name = limited and "lab-limited" or "lab-generator"
  local s = game.create_surface(name .. "-" .. q, {
    width=192, height=192, default_enable_all_autoplace_controls=false
  })
  s.generate_with_lab_tiles = true
  s.request_to_generate_chunks({0,0}, 3)
  s.force_generate_chunk_requests()
  local function place(name,x,quality)
    return assert(s.create_entity{
      name=name, position={x,0}, force="player", quality=quality or "normal"
    })
  end
  place("substation",0)
  local machine = place(name,4.5,q)
  local load = place("lab-load",-4)
  assert(machine.electric_network_id == load.electric_network_id)
  local fuel = machine.get_fuel_inventory()
  assert(fuel.insert{name="lab-fuel",count=40} == 40)
  return {machine=machine,load=load}
end

local function sample(cell)
  local g = cell.machine
  return {
    output=cell.load.energy,
    pieces=g.get_fuel_inventory().get_item_count("lab-fuel"),
    remaining=g.burner.remaining_burning_fuel,
    pollution=g.surface.get_total_pollution()
  }
end

script.on_event(defines.events.on_tick,function(event)
  if event.tick==1 then
    game.map_settings.pollution.enabled=true
    game.map_settings.pollution.ageing=0
    storage.rows={normal=init("normal"),rare=init("rare"),
      limited=init("normal",true),limited_rare=init("rare",true)}
  elseif event.tick==361 then
    for _,cell in pairs(storage.rows) do cell.first=sample(cell) end
  elseif event.tick==3961 then
    local values={}
    for q,cell in pairs(storage.rows) do
      values[q]={start=cell.first,finish=sample(cell)}
    end
    helpers.write_file("burner.json",helpers.table_to_json(values),false)
  end
end)
