-- Receiver prototype families in PyCoalProcessing 3.1.9, scripts/beacons.lua.
-- py_beacons has mutators but no reader. Do not use a mutator to probe the
-- current policy. The calculator reports the assumption in every scenario.
local families = {}
for family in ([[
    antelope-enclosure arqad-hive arthurian-pen auog-paddock bhoddos-culture
    cadaveric-arum cridren-enclosure dhilmos-pool dingrits-pack ez-ranch
    fawogae-plantation fish-farm fwf grods-swamp guar-gum-plantation
    kicalk-plantation kmauts-enclosure moondrop-greenhouse moss-farm
    mukmoux-pasture navens-culture phadai-enclosure phagnot-corral
    prandium-lab ralesia-plantation rc rennea-plantation sap-extractor
    scrondrix-pen seaweed-crop simik-den sponge-culture trits-reef
    tuuphra-plantation ulric-corral vonix-den vrauks-paddock xenopen
    xyhiphoe-pool yaedols-culture yotoi-aloe-orchard zipir-reef
]]):gmatch("%S+") do families[family] = true end

local receiver = {
    ["assembling-machine"]=true, furnace=true, ["rocket-silo"]=true,
    ["mining-drill"]=true, lab=true, ["agricultural-tower"]=true
}

return function()
    local mode = settings.startup["future-beacons"]
    assert(mode and type(mode.value) == "boolean" and remote.interfaces.py_beacons,
           "unknown Py beacon interface")
    local exempt, towers, ignored = {}, {}, {}
    for name, prototype in pairs(prototypes.entity) do
        if receiver[prototype.type] then
            if families[name:match("^(.-)%-mk..+") or name] then exempt[name] = true end
            -- The engine resolves omitted allowed_effects differently by
            -- prototype type. A zero slot count alone is NOT sufficient.
            local accepts = false
            for _, allowed in pairs(prototype.allowed_effects or {}) do
                if allowed then accepts = true break end
            end
            local settings = prototype.effect_receiver
            if not accepts or (settings and not settings.uses_beacon_effects) then
                ignored[name] = true
            end
        end
        if prototype.type == "beacon" and
           (name:find("^beacon%-AM") or name:find("^diet%-beacon%-AM")) then
            towers[name] = true
        end
    end
    return {separate=mode.value, exempt=exempt, ignored=ignored, towers=towers}
end
