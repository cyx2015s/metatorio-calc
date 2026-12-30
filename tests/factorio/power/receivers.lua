-- Use the last row of the isolated map and the same 1200-tick window
-- as the working lanes. Measure the *entire* network, including towers.
local receivers={}
function receivers.setup(surface,place)
  local cases={
    {"omit"},{"empty"},{"disabled"},{"intrinsic"},{"zero-limit"},
    {"only-speed"},{"only-energy"},{"both-effects"},{"category"},{"no-category"},
    {"both-effects","no-speed"},{"both-effects","only-efficiency"},
    {"only-speed",nil,"split"},{"only-speed",nil,"combined"},
    {"both-effects",nil,"combined"}
  }
  local rows={}
  for i,c in ipairs(cases) do
    local x,y=(i-8)*20,136
    place(surface,"substation",x,y)
    local row={id=c[2] or (c[3] and c[1].."-"..c[3]) or c[1], towers={}}
    row.source=place(surface,"melec-source",x-4,y)
    row.source.energy=150000000
    local m=place(surface,"melec-"..c[1],x+4.5,y+0.5)
    row.machine=m
    local recipe=c[2] and "melec-"..c[2] or "iron-gear-wheel"
    m.set_recipe(recipe)
    assert(m.get_recipe().name==recipe)
    assert(m.get_inventory(defines.inventory.crafter_input).insert{name="iron-plate",count=100}==100)
    local function tower(offset)
      local b=place(surface,"melec-sender",x+4.5,y+0.5+offset)
      table.insert(row.towers,b)
      return b.get_module_inventory()
    end
    local inv=tower(4)
    if c[3]=="combined" then
      assert(inv.insert{name="melec-combined",count=1}==1)
    else
      assert(inv.insert{name="speed-module",count=1}==1)
      if c[3]=="split" then inv=tower(-4) end
      assert(inv.insert{name="efficiency-module",count=1}==1)
    end
    table.insert(rows,row)
  end
  return rows
end

function receivers.sample(rows)
  local result={}
  for _,row in ipairs(rows) do
    local net,m=row.source.electric_network_id,row.machine
    assert(net==m.electric_network_id and row.source.energy>0)
    local energy=row.source.energy+m.energy
    for _,b in ipairs(row.towers) do
      assert(b.electric_network_id==net)
      energy=energy+b.energy
    end
    local list=m.get_beacons()
    result[row.id]={net=net, energy=energy, work=m.products_finished+m.crafting_progress,
      towers=#row.towers, received=list and #list or 0, speed=m.crafting_speed,
      consumption=m.consumption_bonus}
  end
  return result
end
return receivers
