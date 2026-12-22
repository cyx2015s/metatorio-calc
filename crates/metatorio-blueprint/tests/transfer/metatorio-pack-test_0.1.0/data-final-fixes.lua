-- Test only. Inherit the local game's graphics and sounds. No control
-- script, additional logistics behavior or extra item sources.
local function clone(kind, source, name)
  local v = table.deepcopy(data.raw[kind][source])
  v.name = name
  return v
end

local function placeable(kind, base, id, w, h)
  local entity = clone(kind, base, id)
  entity.minable = {mining_time = 0.2, result = id}
  entity.collision_box = {{-w/2 + 0.16, -h/2 + 0.16}, {w/2 - 0.16, h/2 - 0.16}}
  entity.selection_box = {{-w/2, -h/2}, {w/2, h/2}}
  entity.fast_replaceable_group = nil
  entity.next_upgrade = nil
  local item = clone("item", base, id)
  item.place_result = id
  local recipe = clone("recipe", "iron-chest", id)
  recipe.results = {{type = "item", name = id, amount = 1}}
  recipe.enabled, recipe.auto_recycle = true, false
  data:extend({entity, item, recipe})
  return entity
end

-- The first box can serve nine distinct products, but not all twelve scrap outputs.
placeable("container", "iron-chest", "alpha-shallow-crate", 4, 5).inventory_size = 10
placeable("container", "iron-chest", "delta-narrow-warehouse", 3, 7).inventory_size = 32
placeable("container", "iron-chest", "sigma-depot", 7, 5).inventory_size = 64

-- A non-square source with an offset discharge, one item of each type
-- per craft, and its own input, category, equipment and target.
local sieve = placeable("furnace", "recycler", "delta-sieve", 3, 5)
sieve.crafting_categories = {"delta-separation"}
sieve.vector_to_place_result = {-0.65, -2.88}
sieve.crafting_speed = 1
sieve.module_slots = 0
local outputs = {}
for _, name in ipairs({
  "delta-flake", "stone", "copper-ore", "iron-ore", "sulfur",
  "coal", "iron-plate", "copper-plate", "plastic-bar"
}) do
  table.insert(outputs, {type = "item", name = name, amount = 1})
end
data:extend({
  clone("item", "iron-gear-wheel", "delta-gravel"),
  clone("item", "iron-gear-wheel", "delta-flake"),
  {type = "recipe-category", name = "delta-separation"},
  {
    type = "recipe", name = "delta-screen", categories = {"delta-separation"},
    enabled = true, energy_required = 1, auto_recycle = false,
    ingredients = {{type = "item", name = "delta-gravel", amount = 1}},
    results = outputs, main_product = "delta-flake"
  }
})

-- The custom fixed recipe conflicts with two products of the sieve.
local vault = placeable("rocket-silo", "rocket-silo", "epsilon-carrier", 4, 4)
vault.fixed_recipe = "epsilon-portion"
local goods = clone("recipe", "rocket-part", vault.fixed_recipe)
goods.ingredients = {
  {type = "item", name = "delta-flake", amount = 1},
  {type = "item", name = "copper-ore", amount = 1}
}
goods.enabled = true
data:extend({goods})

-- Test a single-solid feed on a wet branch. The raw material and
-- the second solid come from different cuts of a multi-product recipe.
data:extend({
  clone("fluid", "sulfuric-acid", "delta-brine"),
  clone("item", "stone-brick", "delta-salt"),
  {
    type = "recipe", name = "delta-leach", categories = {"chemistry"},
    enabled = true, auto_recycle = false, energy_required = 6,
    ingredients = {
      {type = "item", name = "delta-flake", amount = 4},
      {type = "fluid", name = "water", amount = 10}
    },
    results = {{type = "fluid", name = "delta-brine", amount = 20}}
  },
  {
    type = "recipe", name = "delta-precipitate", categories = {"chemistry"},
    enabled = true, auto_recycle = false, energy_required = 2,
    ingredients = {
      {type = "item", name = "stone", amount = 1},
      {type = "fluid", name = "delta-brine", amount = 20}
    },
    results = {{type = "item", name = "delta-salt", amount = 1}}
  }
})
