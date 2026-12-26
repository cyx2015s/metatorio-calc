-- Offline authoring example for Lua 5.2+. No game or calculator API needed.
--   lua example/extensions/furnace-area.lua
--   lua example/extensions/furnace-area.lua nauvis
-- The first form is for an ordinary factory, the second for a universe.
-- Redirect stdout to a UTF-8 JSON file. Only this data enters Metatorio.
local planet = arg[1]
assert(not arg[2] and (not planet or planet:match("^[a-z0-9_-]+$")),
       "usage: lua furnace-area.lua [planet-prototype-name]")
local location = planet and ('{"kind":"planet","name":"%s"}'):format(planet) or "null"

-- Fixed vanilla footprints. The author owns this table and its assumptions.
-- Use a proper JSON library for arbitrary names or free-form user input.
local furnaces = {
  {"stone-furnace", 2, 2},
  {"steel-furnace", 2, 2},
  {"electric-furnace", 3, 3},
}
local terms = {}
for _, f in ipairs(furnaces) do
  assert(f[1]:match("^[a-z0-9_-]+$"))
  terms[#terms + 1] = ('    {"location":%s,"measure":{"machine":{"id":"%s","quality":"normal"}},"factor":%d}')
    :format(location, f[1], f[2] * f[3])
end
print(([[{
  "version": 1,
  "id": "example:normal-furnace-area%s",
  "label": "普通熔炉占地%s",
  "unit": "格",
  "assumptions": [
    "仅计普通品质的石炉、钢炉和电炉，采用原版尺寸。",
    "按连续运行台数估算。实际建造需取整，另留物流、插件塔和间距。"
  ],
  "terms": [
%s
  ]
}]]):format(planet and "-" .. planet or "", planet and " · " .. planet or "", table.concat(terms, ",\n")))
