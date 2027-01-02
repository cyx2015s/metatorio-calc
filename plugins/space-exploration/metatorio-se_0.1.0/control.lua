-- The only mutable output is script-output/metatorio-se.json. No surface
-- generation, force changes, player inventory or player identity is needed.
local snapshot = require("snapshot")

commands.add_command("metatorio-se", "Export known zones. 'all' also reveals undiscovered zones.", function(cmd)
    local player = cmd.player_index and game.get_player(cmd.player_index)
    if not player then return end
    if cmd.parameter and cmd.parameter ~= "all" then
        player.print("/metatorio-se [all]")
        return
    end
    if cmd.parameter == "all" and not player.admin then
        player.print("Only an admin may export undiscovered zones.")
        return
    end
    local data = snapshot(player.force, cmd.parameter == "all")
    helpers.write_file("metatorio-se.json", helpers.table_to_json(data), false, player.index)
    player.print("Metatorio: " .. #data.zones .. " zones → script-output/metatorio-se.json")
end)
