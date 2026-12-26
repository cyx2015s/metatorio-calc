-- Lua 5.2+. Run this generator outside Metatorio. All identifiers are fixed
-- literals. Only validated numbers from the command line enter the JSON.
local drive = assert(tonumber(arg[1] or "9"), "expected drive capacity in kW")
local recovery = assert(tonumber(arg[2] or "0.75"), "expected recovery fraction")
assert(drive >= 0 and drive < math.huge, "invalid drive capacity")
assert(recovery >= 0 and recovery <= 1, "recovery must lie in [0, 1]")

-- Quantities per tonne of concentrate. Wash and rinse draw from the same
-- clean-water line. Only the wash stage sends dirty water to the recycler.
local routes = {
    { id="wet", ore=1, wash=1.5, rinse=0.5, returned=1, power=2, cost=1 },
    { id="dry", ore=2, wash=0,   rinse=0.5, returned=0, power=1, cost=2 },
}

local function term(row, rate)
    return string.format('{"row":"%s","rate":%.17g}', row, rate)
end

local columns = {}
local function activity(id, unit, cost, terms)
    columns[#columns + 1] = string.format(
        '    {"id":"%s","unit":"%s","cost":%.17g,"terms":[\n      %s\n    ]}',
        id, unit, cost, table.concat(terms, ",\n      "))
end

activity("mine", "t/h", 2, {term("ore", 1)})
activity("pump", "m3/h", 1, {term("water/clean", 1)})
for _, r in ipairs(routes) do
    local terms = {
        term("ore", -r.ore), term("concentrate", 1), term("drive", r.power),
        term("water/clean", -r.rinse),
    }
    if r.wash > 0 then
        terms[#terms + 1] = term("water/clean", -r.wash)
        terms[#terms + 1] = term("water/return", r.returned)
    end
    activity("process/" .. r.id, "t/h", r.cost, terms)
end
activity("recover", "m3/h", 0.25, {
    term("water/return", -1), term("water/clean", recovery), term("drive", 0.5)
})

print(string.format([[{
  "version": 1,
  "model": {
    "id": "ore-washing",
    "cost_unit": "credits/h",
    "fidelity": "exact",
    "assumptions": [
      "Continuous steady state. No startup inventory or batch constraints.",
      "All returned water is treated. Recovery fraction %.17g. Other water is lost."
    ]
  },
  "rows": [
    {"id":"ore","unit":"t/h","bound":{"equal":0}},
    {"id":"water/clean","unit":"m3/h","bound":{"equal":0}},
    {"id":"water/return","unit":"m3/h","bound":{"equal":0}},
    {"id":"concentrate","unit":"t/h","bound":{"at-least":6}},
    {"id":"drive","unit":"kW","bound":{"at-most":%.17g}}
  ],
  "activities": [
%s
  ]
}]], recovery, drive, table.concat(columns, ",\n")))
