local cases = require("cases")
for name, values in pairs(cases.fluids) do
  local f = table.deepcopy(data.raw.fluid.water)
  f.name, f.default_temperature, f.max_temperature = name, 25, values[3] or 525
  f.heat_capacity = "1kJ"
  if values[1] > 0 then f.fuel_value = values[1].."kJ" end
  f.emissions_multiplier = values[2]
  data:extend{f}
end
local function output(name, lo, hi)
  local f = table.deepcopy(data.raw.fluid.water)
  f.name, f.default_temperature, f.max_temperature = name, lo, hi
  data:extend{f}
end
output("meter-brine", -5.5, 100)
output("meter-cold-brine", -8.125, -3.25)
for _, r in ipairs(cases.rows) do
  local g = table.deepcopy(data.raw.generator["steam-engine"])
  g.name, g.minable, g.fast_replaceable_group, g.next_upgrade = r.name, nil, nil, nil
  g.burns_fluid, g.destroy_non_fuel_fluid = r.burn, r.destroy
  g.minimum_input_temperature, g.maximum_temperature = nil, r.top or 125
  g.fluid_box.filter = r.filter and r.fluid or nil
  g.fluid_usage_per_tick, g.effectivity = r.rate or 1, r.effectivity or 1
  if not r.derived then g.max_power_output = r.power or "2MW" end
  g.scale_fluid_usage = not r.unscaled
  if r.passive then g.emissions_per_second = {pollution=3} end
  if not r.quiet then g.energy_source.emissions_per_minute = {pollution=60} end
  g.energy_source.output_flow_limit = r.limit
  if r.spent then
    local top = table.remove(g.fluid_box.pipe_connections)
    top.flow_direction = "output"
    g.output_fluid_box = {
      volume=200, production_type="output", filter=r.outlet or "water", pipe_connections={top}
    }
    g.spent_fluid = {name=r.outlet or "water", temperature=30, amount=0.5}
    if r.outlet then g.spent_fluid.temperature = r.grade end
  end
  data:extend{g}
end
local load = table.deepcopy(data.raw["electric-energy-interface"]["electric-energy-interface"])
load.name, load.minable = "meter-load", nil
load.energy_source = {
  type="electric", usage_priority="primary-input", drain="0W",
  buffer_capacity="2GJ", input_flow_limit="100MW", output_flow_limit="0W"
}
load.energy_production, load.energy_usage = "0W", "0W"
data:extend{load}
