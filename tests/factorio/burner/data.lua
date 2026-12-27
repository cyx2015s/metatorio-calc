local generator = table.deepcopy(data.raw["burner-generator"]["burner-generator"])
generator.name = "lab-generator"
generator.max_power_output = "120kW"
generator.burner.emissions_per_minute = {pollution=60}
generator.burner.effectivity = 2
local coal = table.deepcopy(data.raw.item.coal)
coal.name = "lab-fuel"
coal.fuel_value = "1.2MJ"
local load = table.deepcopy(data.raw["electric-energy-interface"]["electric-energy-interface"])
load.name = "lab-load"
load.energy_source = {
  type="electric", usage_priority="primary-input", drain="0W",
  buffer_capacity="200MJ", input_flow_limit="100MW", output_flow_limit="0W"
}
load.energy_production, load.energy_usage = "0W", "0W"
local limited = table.deepcopy(generator)
limited.name = "lab-limited"
limited.energy_source.output_flow_limit = "60kW"
data:extend{generator,limited,coal,load}
