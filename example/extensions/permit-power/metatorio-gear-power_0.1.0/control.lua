-- Record the subject of the offline experiment, never change the force.
remote.add_interface("metatorio-capture:metatorio-gear-power", {
    capture_v1 = function()
        local machine = assert(prototypes.entity["assembling-machine-2"])
        return {machine=machine.name}
    end
})
