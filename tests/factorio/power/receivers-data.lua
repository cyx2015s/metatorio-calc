-- Working recipe and machine restrictions can reject a module broadcast
-- without disconnecting the beacon. Compare two modules on one tower.
local function machine(id, allowed, slots, receiver, categories)
  local m=table.deepcopy(data.raw["assembling-machine"]["assembling-machine-2"])
  m.name="melec-"..id
  m.minable, m.next_upgrade, m.fast_replaceable_group=nil, nil, nil
  m.allowed_effects, m.module_slots=allowed, slots or 0
  m.effect_receiver, m.allowed_module_categories=receiver, categories
  data:extend{m}
end
machine("omit")
machine("empty",{})
machine("only-speed",{"speed"},2)
machine("only-energy",{"consumption"},2)
local effects={"speed","consumption"}
machine("both-effects",effects)
machine("category",effects,2,nil,{"efficiency"})
machine("no-category",effects,2,nil,{})
machine("disabled",effects,2,{uses_beacon_effects=false})
machine("intrinsic",{},0,{base_effect={speed=0.25,consumption=0.2}})
machine("zero-limit",effects,0,{
  base_effect={speed=0.5,consumption=-0.4},
  speed_limits={high=0},consumption_limits={low=0},productivity_limits={high=0}
})
for _,id in ipairs{"no-speed","only-efficiency"} do
  local r=table.deepcopy(data.raw.recipe["iron-gear-wheel"])
  r.name, r.enabled="melec-"..id, true
  if id=="no-speed" then r.allow_speed=false else r.allowed_module_categories={"efficiency"} end
  data:extend{r}
end
local b=table.deepcopy(data.raw.beacon.beacon)
b.name="melec-sender"
b.minable, b.next_upgrade, b.fast_replaceable_group=nil, nil, nil
b.distribution_effectivity, b.distribution_effectivity_bonus_per_quality_level=1,0
b.profile={1,0.75}
data:extend{b}
local mixed=table.deepcopy(data.raw.module["speed-module"])
mixed.name, mixed.hidden="melec-combined", true
mixed.effect={speed=0.3,consumption=-0.2}
data:extend{mixed}
