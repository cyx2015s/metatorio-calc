-- All tests in local copies. The stock assembling-machine-2 is never changed.
local function machine(name, drain, consumption)
  local m = table.deepcopy(data.raw["assembling-machine"]["assembling-machine-2"])
  m.name = name
  m.minable, m.next_upgrade, m.fast_replaceable_group = nil, nil, nil
  m.energy_source.drain = drain
  if consumption then m.effect_receiver = {base_effect={consumption=consumption}} end
  data:extend{m}
end
machine("melec-limit", "12kW")
machine("melec-zero", "0W")
machine("melec-base", nil, 0.3)
machine("melec-both", "12kW", 0.3)
local extra = table.deepcopy(data.raw.module["efficiency-module"])
extra.name = "melec-plus"
extra.effect = {consumption=0.30}
extra.hidden = true
data:extend{extra}
local source = table.deepcopy(data.raw["electric-energy-interface"]["electric-energy-interface"])
source.name = "melec-source"
source.energy_source = {
  type="electric", usage_priority="primary-output", drain="0W",
  buffer_capacity="200MJ", input_flow_limit="0W", output_flow_limit="100MW"
}
source.energy_production, source.energy_usage = "0W", "0W"
source.minable = nil
data:extend{source}

if mods.quality then
  require("receivers-data")
  data.raw.quality.rare.crafting_machine_energy_usage_multiplier=1.2
  for _,pair in ipairs{{"melec-rare",false},{"melec-rare12","12kW"},{"melec-rare-off",false},{"melec-rare-global",false}} do
    machine(pair[1],pair[2] or nil)
    local m = data.raw["assembling-machine"][pair[1]]
    m.quality_affects_energy_usage = m.name ~= "melec-rare-off"
    if m.name~="melec-rare-global" then m.energy_usage_quality_multiplier={rare=1.6} end
    m.crafting_speed_quality_multiplier={rare=1}
  end
  local d=table.deepcopy(data.raw["mining-drill"]["electric-mining-drill"])
  d.name="melec-miner"
  d.minable, d.next_upgrade, d.fast_replaceable_group = nil, nil, nil
  d.energy_source.drain="7kW"
  data:extend{d}
end
