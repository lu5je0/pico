-- Only trusted configuration is evaluated. A program report is plain data.
local keys, events = {}, {}
local pico = { keymap = {}, clipboard = {}, pass = {}, log = print }
local active

function pico.keymap.set(key, fn, opts)
    opts = opts or {}
    assert(type(key) == "string" and type(fn) == "function", "expected a shortcut and function")
    assert(opts.app == nil or (type(opts.app) == "string" and opts.app ~= ""), "invalid app")
    for name in pairs(opts) do
        assert(name == "app" or name == "desc", "unsupported keymap option: " .. name)
    end
    keys[#keys + 1] = { key, opts.app, fn }
end

function pico.on(event, fn)
    assert(event == "program_changed" and type(fn) == "function", "expected program_changed and function")
    events[#events + 1] = fn
end

local function clipboard()
    assert(active and active.read, "clipboard is only available in a key callback")
    if not active.loaded then
        active.mime, active.text = active.read()
        active.loaded = true
    end
    return active
end

function pico.clipboard.has_image() return (clipboard().mime or ""):sub(1,6) == "image/" end
function pico.clipboard.has_files() return clipboard().mime == "text/uri-list" end
function pico.clipboard.has_text() return clipboard().text ~= nil end
function pico.clipboard.text() return clipboard().text end
function pico.clipboard.mime_types() return { clipboard().mime } end

local function effect(pane, name, arg)
    assert(active and active.read and pane == active.pane, "inactive pane")
    assert(not active.effect, "only one action per shortcut")
    assert(name == "image" or name == "prepare" or type(arg) == "string", "expected a string")
    active.effect, active.arg = name, arg
end

local Pane = {}
Pane.__index = Pane
function Pane:id() return self.data.id end
function Pane:title() return self.data.title end
function Pane:program() return self.data.program end
function Pane:hostname() return self.data.hostname end
function Pane:is_ssh() return self.data.ssh end
function Pane:is_persistent() return self.data.persistent end
function Pane:paste_events() return self.data.paste_events end
function Pane:paste(text) effect(self, "paste", text) end
function Pane:send_text(text) effect(self, "send", text) end
function Pane:send_key(key) effect(self, "key", key) end
function Pane:paste_image()
    assert(pico.clipboard.has_image(), "clipboard has no image")
    effect(self, "image")
end

-- Completion is scoped to the original pane and may only paste text.
function Pane:prepare_files(complete, options)
    assert(type(complete) == "function", "expected completion callback")
    if options ~= nil then
        assert(type(options) == "table", "expected prepare_files options")
        for key, value in pairs(options) do
            assert(key == "image_filter", "unknown prepare_files option: " .. tostring(key))
            assert(type(value) == "function", "image_filter must be a function")
        end
    end
    assert(pico.clipboard.has_files() or pico.clipboard.has_image(), "clipboard has no files")
    effect(self, "prepare")
    if options and options.image_filter and pico.clipboard.has_image() then
        local plan = options.image_filter(clipboard().mime)
        if plan ~= nil then
            assert(type(plan) == "table" and type(plan.mime) == "string" and type(plan.command) == "table",
                "image_filter must return nil or { mime = ..., command = {...} }")
            active.image_filter = plan
        end
    end
    active.complete = function(paths)
        local ctx = { pane = self, read = function() error("clipboard snapshot expired") end }
        active = ctx
        local ok, err = pcall(complete, paths)
        active = nil
        if not ok then error(err, 0) end
        assert(ctx.effect == "paste", "complete with pane:paste(text)")
        return ctx.arg
    end
end

local function dispatch(fn, data, program, read)
    local pane = setmetatable({data = data}, Pane)
    local ctx = { pane = pane, read = read }
    active = ctx
    local ok, result = pcall(fn, pane, program)
    active = nil
    if not ok then error(result, 0) end
    if result == pico.pass then return "pass" end
    return ctx.effect or "consume", ctx.arg, ctx.complete, ctx.image_filter
end

function pico.clipboard.paste_image() return active.pane:paste_image() end
return pico, keys, events, dispatch
