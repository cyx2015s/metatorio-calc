-- Isolated recipe chains with perishable imports. Both inputs must
-- remain controlled when a bank is moved to another edge of the field.
local function ordinary(k, n)
  return {type = "item", name = k, amount = n or 1}
end
local function add_line(tag, w, h, lifetime)
  local mill = placeable("assembling-machine", "assembling-machine-3", tag .. "-mill", w, h)
  mill.crafting_categories = {tag}
  mill.crafting_speed = 1
  mill.module_slots = 0
  mill.fluid_boxes = nil
  local feed = clone("item", "biter-egg", tag .. "-capsule")
  feed.spoil_ticks = 60 * lifetime
  feed.stack_size = 16
  data:extend({feed, {type = "recipe-category", name = tag}})
  local function recipe(suffix, time, inputs)
    local id = tag .. "-" .. suffix
    data:extend({
      clone("item", "iron-gear-wheel", id),
      {type = "recipe", name = id, categories = {tag}, enabled = true,
       auto_recycle = false, energy_required = time, ingredients = inputs, results = {ordinary(id)}}
    })
    return id
  end
  local sheet = recipe("sheet", 1, {ordinary("iron-plate", 2), ordinary("coal")})
  local case = recipe("case", 3, {ordinary(sheet, 2), ordinary("copper-plate", 4)})
  local gear = recipe("bearing", 7, {ordinary(sheet), ordinary("steel-plate")})
  local medium = recipe("medium", 12, {ordinary(gear), ordinary(case), ordinary("stone")})
  recipe("film", 24, {ordinary(medium), ordinary(feed.name)})
  recipe("roll", 18, {ordinary(medium), ordinary(gear), ordinary(case), ordinary(feed.name)})
end
add_line("kappa-short", 3, 4, 600)
add_line("kappa-wide", 5, 3, 900)
