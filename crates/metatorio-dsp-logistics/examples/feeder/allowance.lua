-- Only declared, validated scalar values are visible. The result is an
-- inert input for the feed/v1 implementation, never a pricing callback.
local _, api = ...
return api.array{
    {id="reserve", label="预留比例", value=0, min=0, max=100, unit="%"}
}, function(values)
    local belt = api.lookup("choice", "route/belt")
    local lanes = api.lookup("choice", "route/lanes")
    local rated = api.lookup("belt-per-second", belt) * lanes
    return {maximum_per_second=rated * ((100 - values.reserve) / 100)}
end
