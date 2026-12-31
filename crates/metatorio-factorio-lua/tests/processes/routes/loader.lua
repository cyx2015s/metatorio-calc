local api = ...
local host = {["end"]="host"}
return api.array{{
    id="load", title="Load", machine="loader", watts=20, base_cost=4,
    ports=api.array{{
        location={kind="planet",name="gleba"},
        kind="fluid",name="coolant",temperature=api.array{15,15},rate=-2
    }},
    route={
        fixed={host={kind="planet",name="nauvis"},peer={kind="space"}},
        rate=3, input=host, output={["end"]="peer"}, lift=host,
        charges={fixed=1,kilograms=1}
    }
}}
