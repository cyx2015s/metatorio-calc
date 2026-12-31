local api = ...

-- The same item and quality enter at one endpoint and leave at the other.
-- An orbital pair always has ground as host, even on the return journey.
local ground = { ["end"] = "host" }
local platform = { ["end"] = "peer" }
return api.array{
    {
        id = "outbound", title = "地面发件",
        route = {
            input = ground, output = platform, lift = ground,
            charges = { kilograms = 1 }
        }
    },
    {
        id = "return", title = "平台投件",
        route = {
            input = platform, output = ground,
            charges = { stacks = 1, spoilage = 1 }
        }
    }
}
