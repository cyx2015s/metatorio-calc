-- A script-controlled container with two drives. The fine screen is
-- optional, and cannot operate at the high vibration of the fast drive.
local api = ...
local modes = api.array()
local machine = api.lookup("entity", "sorter")
if machine == api.null then return modes end
assert(machine.type == "container", "分拣机应为脚本控制的容器")

local function item(name, rate)
    return {kind="item", name=name, rate=rate}
end

local function mode(id, drive, screen, output, rate, watts)
    modes[#modes + 1] = {
        id=id, title="矿料分拣", machine="sorter", watts=watts,
        facets=api.array{
            {key="drive", label="驱动", value=drive, text=drive == "fast" and "高速" or "静音"},
            {key="screen", label="筛网", value=screen, text=screen == "coarse" and "粗筛" or "细筛"}
        },
        ports=api.array{
            item("ore", -rate), item(output, rate),
            item("die", -2 * rate), item("die", 2 * rate)
        }
    }
end

mode("fast",  "fast",  "coarse", "plate", 3, 3000000)
mode("quiet", "quiet", "coarse", "plate", 1,  500000)
if api.lookup("item", "fine-plate") ~= api.null then
    mode("quiet-fine", "quiet", "fine", "fine-plate", 0.75, 500000)
end
return modes
