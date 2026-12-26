script.on_event(defines.events.on_tick, function(event)
  if event.tick ~= 1 then return end
  local weights = {}
  for name, item in pairs(prototypes.item) do
    weights[name] = assert(item.weight, name)
  end
  helpers.write_file("weights.json", helpers.table_to_json(weights), false)
  helpers.write_file("weight-mods.json", helpers.table_to_json({
    base = script.active_mods.base,
    quality = script.active_mods.quality ~= nil,
    space_age = script.active_mods["space-age"] ~= nil,
  }), false)
end)
