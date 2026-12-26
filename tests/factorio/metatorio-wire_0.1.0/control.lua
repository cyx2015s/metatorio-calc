-- Minimal provider. An unlock alone is insufficient evidence of a replacement.
remote.add_interface("metatorio-profile:metatorio-wire", {
    snapshot_v1 = function(request)
        local recipes = game.forces[request.force].recipes
        if recipes["copper-cable"].enabled or not recipes["metatorio-fine-wire"].enabled then
            return {status = "unsupported", reason = "wire choice is unresolved"}
        end
        return {status = "exact", selections = {{
            source = "wire:drawing", choice = "fine",
            recipe_replacements = {{from = "copper-cable", to = "metatorio-fine-wire"}}
        }}}
    end
})
