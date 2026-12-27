-- A minimal third-party editor for a single force flag.
local input, api = ...
local recipe, enabled = input.payload.recipe, input.payload.enabled
assert(input.version == "0.1.0" and type(recipe) == "string" and type(enabled) == "boolean")
local fields = api.array{{
    id="permission", label=recipe, value=enabled and "yes" or "no",
    help="只影响此计算副本。",
    options=api.array{{value="yes", label="允许生产"}, {value="no", label="禁止生产"}}
}}
return fields, function(values)
    local change = {source="permission", choice=values.permission}
    if values.permission == "yes" then
        change.enabled_recipes = api.array{recipe}
    else
        change.disabled_recipes = api.array{recipe}
    end
    return {selections=api.array{change}}
end
