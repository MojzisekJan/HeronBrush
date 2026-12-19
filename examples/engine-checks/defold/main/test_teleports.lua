-- Isolate the message handler with an identity rotation and no graphics.
-- lua test_teleports.lua player.script
local game = { teleports = {} }
package.loaded['main.entity_runtime'] = game
for _, n in ipairs({'arena_water', 'gameplay_checks', 'motion_checks'}) do
    package.loaded['main.' .. n] = {}
end
local copies, moved, rotated = 0, 0, 0
local function copy(v)
    copies = copies + 1
    return { value = v }
end
go = {
    property = function() end,
    set_position = function(v) moved = moved + v end,
    set_rotation = function(v, name) assert(name == "cam"); rotated = rotated + v end
}
hash = function(v) return v end
vmath = { vector3 = copy, quat = copy, rotate = function(q, v) return q * v end }
assert(loadfile(arg[1]))()
local state = {vel = 4, look = 1}
for _, mode in ipairs({"0", "2"}) do
    sys = { get_config_string = function() return mode end }
    game.teleports = {}
    copies, moved, rotated = 0, 0, 0
    for i=1,1000 do
        on_message(state, 'portal_transport', {position=2, delta=1, source='a', destination='b'})
    end
    print(mode, #game.teleports, copies, moved, rotated)
    assert(moved == 2000 and rotated == 1000 and state.vel == 4 and state.look == 1)
    if mode == '2' then
        local t=game.teleports[1000]
        assert(t.source=='a' and t.destination=='b')
        assert(t.before_velocity.value==4 and t.after_velocity.value==4)
        assert(t.before_look.value==1 and t.after_look.value==1)
    else
        assert(#game.teleports==0)
    end
end
