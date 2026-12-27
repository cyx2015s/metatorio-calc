local function pump(name,drain,limit)
  local m=table.deepcopy(data.raw["offshore-pump"]["offshore-pump"])
  m.name="test-"..name
  m.minable,m.next_upgrade,m.fast_replaceable_group=nil,nil,nil
  m.energy_usage="50kW"
  m.energy_source={type="electric", usage_priority="secondary-input",
    emissions_per_minute={pollution=6},drain=drain,input_flow_limit=limit}
  data:extend{m}
end
pump("std")
pump("zero","0W")
pump("seven","7kW")
pump("limited","0W","25kW")
pump("tail","7kW","50kW")
pump("open","0W","0W")
pump("both","7kW","25kW")
pump("hard","20kW","5kW")
pump("edge","7kW","52kW")
pump("auto",nil,"25kW")
pump("hardedge","20kW","35kW")
pump("stop","7kW","0W")
local source=table.deepcopy(data.raw["electric-energy-interface"]["electric-energy-interface"])
source.name="pump-supply"
source.energy_source={type="electric", usage_priority="primary-output",
  drain="0W",buffer_capacity="200MJ",input_flow_limit="0W",output_flow_limit="100MW"}
source.energy_production,source.energy_usage="0W","0W"
source.minable=nil
data:extend{source}
