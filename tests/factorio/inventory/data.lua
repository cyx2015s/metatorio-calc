-- Keep each recipe in its own category. An automatic furnace therefore
-- cannot silently select a different way of processing the same source.
local function item(name,n,p)
  return {type="item",name=name,amount=n or 1,independent_probability=p}
end
local a,b,z=item("iron-plate"),item("copper-plate"),item("iron-gear-wheel")
local c,d=item("iron-gear-wheel"),item("copper-plate")
c.shared_probability,d.shared_probability={min=0,max=0.5},{min=0.5,max=1}
local water={type="fluid",name="water",amount=1}
local cases={
  {"basic",{a},{z}}, {"pair",{a,b},{z}}, {"two",{a},{z,b}},
  {"prob",{a},{z,item("copper-plate",1,0.5)}},
  {"zero",{a},{z,item("copper-plate",1,0)}},
  {"same",{a},{z,item("iron-gear-wheel",1,0.5)}},
  {"either",{a},{c,d}}, {"stack",{a},{item("iron-gear-wheel",150)}},
  {"free",{},{z}}, {"liquid",{water},{z}},
  {"fluid-in",{a,water},{z}}, {"fluid-out",{a},{z,water}}
}
local asm=data.raw["assembling-machine"]["assembling-machine-2"]
local furnace=data.raw.furnace["electric-furnace"]
local machines={
  {"as1",asm,1,1},{"as2",asm,2,2},
  {"f0",furnace,0,0},{"f1",furnace,1,1},{"f2",furnace,1,2},
  {"fs",furnace,1,0},{"fr",furnace,0,1}
}
for _,r in ipairs(cases) do
  local id="mpi-"..r[1]
  data:extend{
    {type="recipe-category",name=id},
    {type="recipe",name=id,categories={id},enabled=true,energy_required=0.5,
     ingredients=table.deepcopy(r[2]),results=table.deepcopy(r[3]),main_product="iron-gear-wheel"}
  }
  for _,v in ipairs(machines) do
    local m=table.deepcopy(v[2])
    m.name,m.crafting_categories=id.."-"..v[1],{id}
    m.minable,m.next_upgrade,m.fast_replaceable_group=nil,nil,nil
    m.crafting_speed,m.energy_source=1,{type="void"}
    if v[2]==asm then
      m.ingredient_count,m.max_item_product_count=v[3],v[4]
    else
      m.source_inventory_size,m.result_inventory_size=v[3],v[4]
      m.fluid_boxes=table.deepcopy(asm.fluid_boxes)
    end
    data:extend{m}
  end
end
