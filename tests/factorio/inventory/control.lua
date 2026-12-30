-- Discover the installed pairs by their shared native category. Feed two
-- full batches and measure completed crafts even for stochastic results.
local function start()
  local s=game.create_surface("inventory",{width=128,height=128,default_enable_all_autoplace_controls=false})
  s.generate_with_lab_tiles=true
  s.request_to_generate_chunks({0,0},2)
  s.force_generate_chunk_requests()
  local rows={}
  for id,r in pairs(prototypes.recipe) do
    if id:sub(1,4)=="mpi-" then
      for name,p in pairs(prototypes.entity) do
        if p.crafting_categories and p.crafting_categories[id] then
          local x,y=(#rows%10)*6-27,math.floor(#rows/10)*6-24
          local m=assert(s.create_entity{name=name,position={x+0.5,y+0.5},force="player"})
          if m.type=="assembling-machine" then m.set_recipe(id) end
          -- Inserting fluid first also covers selection from a liquid feed.
          for _,i in pairs(r.ingredients) do
            if i.type=="fluid" and (m.type=="furnace" or m.get_recipe()) then
              m.insert_fluid{name=i.name,amount=2*i.amount}
            end
          end
          local input=m.get_inventory(defines.inventory.crafter_input)
          for _,i in pairs(r.ingredients) do
            if i.type=="item" and input then input.insert{name=i.name,count=2*i.amount} end
          end
          table.insert(rows,{machine=m,recipe=id})
        end
      end
    end
  end
  return rows
end

script.on_event(defines.events.on_tick,function(event)
  if not storage.start then
    storage.rows,storage.start=start(),event.tick
  elseif event.tick-storage.start==150 then
    local measured={}
    for _,r in ipairs(storage.rows) do
      table.insert(measured,{machine=r.machine.name,recipe=r.recipe,finished=r.machine.products_finished})
    end
    helpers.write_file("readings.json",helpers.table_to_json(measured),false)
  end
end)
