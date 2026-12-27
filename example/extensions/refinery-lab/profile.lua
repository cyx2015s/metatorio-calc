-- A hypothetical balance change. The capture remains immutable.
local input, api = ...
assert(input.version == "0.1.0", "unsupported refinery capture")
local raw = input.payload
local fields = api.array{
    {id="recipe", label="炼油配方", value=raw.recipe,
     options=api.array{
        {value="basic", label="保留原配方"},
        {value="advanced", label="替换并启用高等原油加工",
         detail="basic-oil-processing → advanced-oil-processing"}
     }},
    {id="speed", label="速度加成", value=raw.speed, unit="%", min=-80, max=100,
     help="实验范围为 -80% 至 100%。"},
    {id="consumption", label="能耗加成", value=raw.consumption, unit="%", min=-80, max=100,
     help="实验范围为 -80% 至 100%。"}
}
return fields, function(values)
    local rule = {
        source="refinery", choice=values.recipe,
        machine_base_effects=api.array{{
            machine="oil-refinery", speed=values.speed/100,
            consumption=values.consumption/100
        }}
    }
    if values.recipe == "advanced" then
        rule.enabled_recipes = api.array{"advanced-oil-processing"}
        rule.recipe_substitutions = api.array{{
            from="basic-oil-processing", to="advanced-oil-processing"
        }}
    end
    return {selections=api.array{rule}}
end
