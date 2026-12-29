-- Installed by the host. Belt IDs, names and availability come from
-- this catalog and the currently researched technologies.
local input, api = ...
return api.array{
    {id="belt", label="参考传送带", value=input.belts[1].value, options=input.belts},
    {id="lanes", label="并行带数", value=1, min=1, max=4294967295, unit="条"}
}, function(values)
    assert(values.lanes % 1 == 0, "带数需要整数")
    return {belt=tonumber(values.belt), lanes=values.lanes}
end
