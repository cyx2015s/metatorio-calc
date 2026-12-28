-- A hypothetical balance patch. Never infer a player's choice from
-- a stock recipe or from the force's earlier captured state.
local input, api = ...
local machine = input.payload.machine
assert(input.version == "0.1.0" and machine == "assembling-machine-2", "unexpected machine or version")
local fields = api.array{{
    id="consumption", label="开启许可时的基础能耗修正", unit="%",
    value=25, min=0, max=100,
    help="作用于该型号的全部生产，直接设置基础修正。关闭许可则沿用原型。"
}}
return fields, function(values)
    local permission = api.lookup("choice", "metatorio-permit/permission")
    assert(permission == "yes" or permission == "no", "unknown permission")
    if permission == "no" then
        return {inactive=true, selections=api.array{}}
    end
    return {notes=api.array{"假设方案，许可开启时设置组装机 2 的基础能耗修正，影响该型号的所有配方。"},
    selections=api.array{{
        source="power", choice="permitted",
        machine_base_effects=api.array{{machine=machine, consumption=values.consumption/100}}
    }}}
end
