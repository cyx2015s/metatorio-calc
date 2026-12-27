-- This example is independent of all other providers.
remote.add_interface("metatorio-capture:metatorio-permit", {
    capture_v1 = function(request)
        local force = assert(game.forces[request.force])
        local recipe = assert(force.recipes["iron-gear-wheel"])
        return {recipe=recipe.name, enabled=recipe.enabled}
    end
})
