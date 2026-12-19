local stage = "special:herdr-restart"
local bridge = "class:^herdr-restart-" .. pid .. "$"
local function app(id)
    local w = hl.get_window("pid:" .. id)
    if w and w.class == "herdr-app" then return w end
end

local function exchange(from, to)
    local workspace = from.workspace.name
    local focused = from.active
    hl.dispatch(hl.dsp.window.swap({window = from, target = to}))
    assert(to.workspace.name == workspace and from.workspace.name == stage, "Herdr tile swap failed")
    if focused then hl.dispatch(hl.dsp.focus({window = to})) end
end

assert(not herdr_restart, "Herdr is already restarting")
local original = assert(app(pid), "Herdr is not mapped")
assert(not original.floating and not original.group and (original.fullscreen or 0) == 0
    and not original.workspace.special, "Restart postponed: Herdr needs a regular tile")
local rule = {workspace = stage .. " silent", no_initial_focus = true, render_unfocused = true}
local function finish(id)
    if herdr_stage_rule then herdr_stage_rule:set_enabled(false) end
    local holder = hl.get_window(bridge)
    herdr_restart = nil
    if holder then
        if holder.workspace.name ~= stage then
            local replacement = app(id) or hl.get_window("class:^herdr-app$")
            if not replacement then return end
            assert(replacement.workspace.name == stage, "Herdr did not open on the staging workspace")
            exchange(holder, replacement)
        end
        hl.dispatch(hl.dsp.window.close({window = holder}))
    end
end

herdr_restart = {
    owner = owner,
    reserve = function()
        local holder = assert(hl.get_window(bridge))
        assert(holder.workspace.name == stage, "Herdr terminal opened on the wrong workspace")
        if not herdr_stage_rule then
            herdr_stage_rule = hl.window_rule({match = {class = "^herdr-app$"}, workspace = rule.workspace,
                no_initial_focus = true, render_unfocused = true})
        end
        herdr_stage_rule:set_enabled(true)
        exchange(assert(app(pid)), holder)
    end,
    finish = finish,
    cancel = function() finish(pid) end,
}
local restart = herdr_restart
restart.timer = hl.timer(function()
    if herdr_restart == restart then restart.cancel() end
end, {timeout = 100000, type = "oneshot"})
hl.exec_cmd(command, rule)
