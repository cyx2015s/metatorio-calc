-- Test map only. Run both paths without a GUI, network or existing save.
local snapshot = require("__metatorio-se__.snapshot")
script.on_init(function()
    local force = game.forces.player
    helpers.write_file("known.json", helpers.table_to_json(snapshot(force, false)), false)
    helpers.write_file("all.json", helpers.table_to_json(snapshot(force, true)), false)
end)
