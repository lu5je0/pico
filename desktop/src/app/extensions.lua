-- Only trusted configuration is evaluated. Program reports are plain data.
local keys, handlers, events, speeds = {}, {}, {}, {}
local wheel = { fixed = 1 }
local pico = { keymap = {}, scroll = {}, paste = {}, clipboard = {}, pass = {}, log = print }
local active
local loading = true

local Pane = {}
Pane.__index = Pane
local function pane_for(data)
    return setmetatable({data = data}, Pane)
end

-- 规则只在配置加载时注册。when(pane) 在对应输入事件发生时同步判断，
-- 不轮询，不随输出或重绘执行。条件只查询上下文，不读剪贴板、不发送输入。
-- 同类规则从后向前匹配，省略 when 表示无条件匹配。选中后不再尝试其他规则。
local function rule(value, opts, key)
    assert(loading, "register rules during configuration loading")
    if opts == nil then opts = {} end
    assert(type(opts) == "table", "expected options table")
    for name in pairs(opts) do
        assert(name == "when" or (key and name == "desc"), "unsupported option: " .. tostring(name))
    end
    assert(opts.when == nil or type(opts.when) == "function", "expected when(pane)")
    assert(opts.desc == nil or type(opts.desc) == "string", "expected description")
    return { key = key, value = value, when = opts.when }
end

local function match(rules, pane)
    for i = #rules, 1, -1 do
        local r = rules[i]
        if not r.when or r.when(pane) then return r.value end
    end
end

local function resolve_speed(data)
    return match(speeds, pane_for(data)) or wheel.fixed
end

-- 仅离散纵向滚轮触发 when。倍率范围 (0, 80]，默认 1。固定倍率不进入 Lua。
function pico.scroll.set_speed(multiplier, opts)
    assert(type(multiplier) == "number" and multiplier > 0 and multiplier <= 80,
        "scroll multiplier must be greater than 0 and at most 80")
    local r = rule(multiplier, opts)
    if r.when then
        speeds[#speeds + 1] = r
        wheel.resolve = resolve_speed
    else
        speeds = {}
        wheel.fixed, wheel.resolve = multiplier, nil
    end
end

-- 仅对应按键触发 fn(pane)。返回 pico.pass 将按键交还原生按键处理。
function pico.keymap.set(key, fn, opts)
    assert(type(key) == "string" and type(fn) == "function", "expected a shortcut and function")
    keys[#keys + 1] = rule(fn, opts, key)
end

-- 粘贴请求触发 fn(pane, clipboard)。返回 pico.pass 用同一快照执行原生粘贴。
function pico.paste.set_handler(fn, opts)
    assert(type(fn) == "function", "expected paste handler")
    handlers[#handlers + 1] = rule(fn, opts)
end

function pico.on(event, fn)
    assert(loading, "register events during configuration loading")
    assert(event == "program_changed" and type(fn) == "function", "expected program_changed and function")
    events[#events + 1] = function(data)
        fn(pane_for(data), data.program)
    end
end

local function clipboard()
    assert(active and active.read, "clipboard is only available in key or paste callbacks")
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
    assert(not active.effect, "only one action per callback")
    assert(name == "clipboard" or name == "image" or name == "prepare" or type(arg) == "string", "expected a string")
    active.effect, active.arg = name, arg
end

function Pane:id() return self.data.id end
function Pane:title() return self.data.title end
function Pane:program() return self.data.program end
function Pane:app() return self.data.program and self.data.program.app end
function Pane:mouse_tracking() return self.data.mouse_tracking end
function Pane:alternate_screen() return self.data.alternate_screen end
function Pane:bracketed_paste() return self.data.bracketed_paste end
function Pane:hostname() return self.data.hostname end
function Pane:is_ssh() return self.data.ssh end
function Pane:is_persistent() return self.data.persistent end
function Pane:paste_events() return self.data.paste_events end
-- 仅按键回调可请求统一粘贴。paste(text) 直接插入文本，不再触发处理器。
function Pane:paste_clipboard()
    assert(active and active.key, "paste_clipboard requires a key callback")
    effect(self, "clipboard")
end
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

local function invoke(ctx, fn, arg)
    active = ctx
    local ok, result = pcall(fn, ctx.pane, arg)
    active = nil
    if not ok then error(result, 0) end
    return result
end

-- A shortcut may request paste once. Both stages share one pane and lazy snapshot.
local function dispatch(bindings, data, read)
    local pane = pane_for(data)
    local ctx = { pane = pane, read = read }
    if bindings then
        local fn = match(bindings, pane)
        ctx.key = true
        if not fn or invoke(ctx, fn) == pico.pass then return "pass" end
        if ctx.effect ~= "clipboard" then
            return ctx.effect or "consume", ctx.arg, ctx.complete, ctx.image_filter
        end
        ctx.key, ctx.effect = nil, nil
    end
    local handler = match(handlers, pane)
    if not handler or invoke(ctx, handler, pico.clipboard) == pico.pass then return "native" end
    return ctx.effect or "consume", ctx.arg, ctx.complete, ctx.image_filter
end

function pico.clipboard.paste_image() return active.pane:paste_image() end
return pico, function()
    loading = false
    return keys, events, dispatch, wheel
end
