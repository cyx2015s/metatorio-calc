-- Each fluid starts at 25 C and has 1 kJ/unit/K. {fuel kJ/unit, emissions factor, optional maximum temperature}
local fluids = {
  ["meter-0"] = {0, 1},
  ["meter-10"] = {10, 1},
  ["meter-clean"] = {50, 0},
  ["meter-50"] = {50, 1},
  ["meter-900"] = {900, 1},
  ["meter-dirty"] = {50, 2.5},
  ["meter-short"] = {0, 1, 125},
  ["meter-cold"] = {0, 2.5},
}
local rows = {}
local function row(name, fluid, temperature, burn, destroy, options)
  local r = options or {}
  r.name, r.fluid, r.temperature = "meter-"..name, "meter-"..fluid, temperature
  r.burn, r.destroy = burn, destroy
  rows[#rows + 1] = r
end
row("se", "50", 25, true, false)
row("kr", "900", 25, true, false, {rate=0.1, power="4500kW"})
row("burn-low", "10", 25, true, false)
row("burn-half", "50", 25, true, false, {effectivity=0.5})
row("burn-dirty", "dirty", 75, true, false)
row("burn-waste", "dirty", 75, true, false, {unscaled=true})
row("burn-hot", "50", 225, true, true)
row("burn-keep", "0", 25, true, false)
row("burn-destroy", "0", 25, true, true)
row("burn-keep-hot", "cold", 75, true, false)
row("burn-destroy-hot", "cold", 75, true, true)
row("burn-default", "0", 25, true, nil)
row("heat-keep", "0", 25, false, false)
row("heat-destroy", "0", 25, false, true)
row("heat-default", "0", 25, false, nil)
row("heat-with-fuel", "dirty", 25, false, false)
row("heat-low", "0", 35, false, false)
row("heat-dirty", "cold", 75, false, true)
row("heat-waste", "cold", 75, false, true, {unscaled=true})
row("heat-filtered", "cold", 75, false, true, {filter=true})
row("heat-hot", "0", 225, false, false, {power="9MW"})
row("heat-derived", "0", 225, false, true, {filter=true, derived=true})
row("heat-derived-low", "cold", 35, false, false, {filter=true, derived=true})
row("heat-derived-keep", "0", 25, false, false, {filter=true, derived=true})
row("heat-derived-destroy", "0", 25, false, true, {filter=true, derived=true})
row("burn-filtered", "dirty", 75, true, false, {filter=true})
row("burn-limited", "dirty", 75, true, false, {limit="1MW"})
row("burn-limited-waste", "dirty", 75, true, false, {limit="1MW", unscaled=true})
row("heat-limited", "cold", 75, false, false, {limit="1MW"})
row("burn-limited-low", "10", 25, true, false, {limit="1MW"})
row("burn-limited-zero", "50", 25, true, false, {limit="0W"})
row("burn-destroy-zero", "0", 25, true, true, {limit="0W"})
row("burn-spent", "50", 25, true, false, {spent=true})
row("burn-spent-destroy", "0", 25, true, true, {spent=true})
row("heat-spent", "0", 75, false, true, {spent=true})
row("heat-spent-destroy", "0", 25, false, true, {spent=true})
row("burn-derived", "50", 25, true, false, {filter=true, derived=true})
row("burn-derived-hot", "900", 75, true, false, {filter=true, derived=true, rate=0.1})
row("burn-clean", "clean", 75, true, false)
row("burn-limited-below", "10", 25, true, false, {limit="300kW"})
row("heat-limited-below", "cold", 35, false, false, {limit="300kW", unscaled=true})
row("burn-derived-half", "50", 25, true, false, {filter=true, derived=true, effectivity=0.5})
row("burn-derived-double", "50", 25, true, false, {filter=true, derived=true, effectivity=2})
row("burn-double", "50", 25, true, false, {effectivity=2})
row("burn-passive", "dirty", 75, true, false, {passive=true, quiet=true})
row("burn-both", "dirty", 75, true, false, {passive=true})
row("burn-idle", "0", 25, true, false, {passive=true})
row("heat-both", "cold", 35, false, false, {passive=true})
row("heat-short", "short", 35, false, false, {filter=true, derived=true, top=225})
row("heat-short-max", "short", 125, false, false, {filter=true, derived=true, top=225})
-- Distinguish omitted, zero and out-of-range spent temperatures.
local function outlet(label, fluid, temperature)
  row("out-"..label, "50", 25, true, false,
      {spent=true, outlet=fluid, grade=temperature})
end
outlet("missing", "meter-brine")
outlet("zero", "meter-brine", 0)
outlet("positive", "meter-brine", 0.125)
outlet("negative", "meter-brine", -0.125)
outlet("low", "meter-brine", -10)
outlet("high", "meter-brine", 152)
outlet("warm", "water", 5)
outlet("cold", "meter-cold-brine")
return {fluids=fluids, rows=rows}
