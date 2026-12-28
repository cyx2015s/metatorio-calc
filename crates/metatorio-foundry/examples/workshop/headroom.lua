-- A maintenance policy, not an extra constraint on the optimal order.
local order, out = ...
local reserve = 0.10
local worst, margin
for i = 1, order.load_count do
    local row = order.load(i)
    local free = (1 - reserve) * row.network.capacity - row.used
    if not worst or free < margin then
        worst, margin = row.network.id, free
    end
end
if not worst then return end
out.fact("预留 10% 检修容量后的最小余量", margin, "SU")
if margin < 0 then
    -- Only inspect equipment on orders that need intervention.
    local count = 0
    for i = 1, order.mixer_count do
        local row = order.mixer(i)
        if row.machine.network == worst and row.equivalents > 0 then
            count = count + 1
        end
    end
    out.note(string.format("%s 的检修余量不足，涉及 %d 种混料机。", worst, count))
end
