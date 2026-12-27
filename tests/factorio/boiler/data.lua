local src = data.raw.boiler.boiler
for name,capacity in pairs{cold="2.1kJ", hot="2.1kJ", dilute="1.05kJ",low="2.1kJ"} do
    local f = table.deepcopy(data.raw.fluid.water)
    f.name = "lab-"..name
    f.heat_capacity = capacity
    f.default_temperature = 15
    f.max_temperature = name=="low" and 150 or 500
    f.auto_barrel = false
    data:extend{f}
end
local function boiler(name, inside, out, unfiltered, min, max, burner)
    local b = table.deepcopy(src)
    b.name = "lab-"..name
    b.next_upgrade = nil
    b.fast_replaceable_group = nil
    b.mode = inside and "heat-fluid-inside" or "output-to-separate-pipe"
    b.energy_consumption = "3.70125MW"
    if not burner then b.energy_source = {type="void"} end
    b.fluid_box.filter = "lab-cold"
    if unfiltered then b.fluid_box.filter = nil end
    b.fluid_box.volume=1000
    b.output_fluid_box.volume=1000
    if inside then
        b.fluid_box.production_type = "input-output"
        b.target_temperature = nil
        b.output_fluid_box = {volume=10,pipe_connections={},production_type="output"}
    else
        b.target_temperature=250
        if out then b.output_fluid_box.filter="lab-"..out else b.output_fluid_box.filter=nil end
    end
    b.minimum_input_temperature=min
    b.maximum_input_temperature=max
    data:extend{b}
end
boiler("separate",false,"hot")
boiler("ratio",false,"dilute")
boiler("open",false,nil,true)
boiler("burner",false,"hot",false,nil,nil,true)
boiler("inside",true)
boiler("inside-limited",true,nil,false,15,30)
boiler("separate-limited",false,"hot",false,100,200)
boiler("inside-window",true,nil,false,100,200)
boiler("unfiltered-hot",false,"hot",true)
boiler("unfiltered-dilute",false,"dilute",true)
