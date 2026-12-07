-- The model viewer's panel (`--model-viewer`): one unit on show, put
-- through its states, with the graphics settings switched live. The sim
-- half is `/lua/sim/modelviewer.lua`: this panel asks it for a unit or a
-- state with `SimCallback`s and follows the unit it reports
-- (`Sync.ModelViewer`).
--
-- Written against what FAF's, LOUD's and the base game's interface Lua
-- share (the maui controls, `UIUtil`, the combo box), so the one file
-- serves all three.

local UIUtil = import('/lua/ui/uiutil.lua')
local LayoutHelpers = import('/lua/maui/layouthelpers.lua')
local Bitmap = import('/lua/maui/bitmap.lua').Bitmap
local Grid = import('/lua/maui/grid.lua').Grid
local Window = import('/lua/maui/window.lua').Window
local Checkbox = import('/lua/maui/checkbox.lua').Checkbox
local Combo = import('/lua/ui/controls/combo.lua').Combo

-- What the unit fires at, units every game's data has: on the ground a
-- power generator (weapons don't pick a wall on their own), at sea a
-- frigate, in the air a transport (it hovers).
local Target = 'ueb1101'
local SeaTarget = 'ues0103'
local AirTarget = 'uea0104'

-- The terrain asked for: 'auto' (land or sea, by the unit), 'land' or
-- 'sea'.
local terrain = 'auto'

local panel = false
local shown = false
local state = { Move = false, Fire = false, Shield = true, Follow = true, Paused = false, Interface = false, BuildPaused = false }
-- The unit picked last (on show, or being built).
local picked = false

-- Units are listed by kind (a structure is one whatever it stands on,
-- so it is asked first and listed last), then by tech level.
local Kinds = { 'STRUCTURE', 'AIR', 'LAND', 'NAVAL' }
local KindOrder = { STRUCTURE = 4, AIR = 1, LAND = 2, NAVAL = 3 }
local Techs = { 'TECH1', 'TECH2', 'TECH3', 'EXPERIMENTAL' }

-- The grid of unit icons: columns and a cell's size (as many rows as
-- the screen has room for).
local Columns = 6
local Cell = 48
-- Kept clear at the foot of the screen: the engine's status bar draws
-- over the interface there.
local Foot = 90

local function Send(func, args)
    SimCallback({ Func = func, Args = args or {} })
end

local function Console(line)
    ConExecute(line)
end

-- Where `id` comes among `cats` (category names): its first, else after
-- them all.
local function Rank(id, cats)
    for i, cat in cats do
        if categories[cat] and EntityCategoryContains(categories[cat], id) then
            return i
        end
    end
    return table.getn(cats) + 1
end

-- A unit's build icon, as the construction panel finds it; nil for a
-- unit that has none (civilians, operation units).
local function UnitIcon(id)
    local icon = UIUtil.UIFile('/icons/units/' .. id .. '_icon.dds', true)
    if icon and DiskGetFileInfo(icon) then
        return icon
    end
end

-- The names of the kinds, in `KindOrder`, and of the units with no icon.
local KindNames = { 'Air', 'Land', 'Naval', 'Structures', 'Other', 'No icon' }

-- A faction's units in groups, `{ Name =, Ids = }`: by kind (air, land,
-- naval, structures, the rest), then those with no icon; in a group by
-- tech level, then id.
local function Units(faction)
    local cats = categories[faction]
    if not cats then
        return {}
    end
    local keyed = {}
    for _, id in EntityCategoryGetUnitList(cats) do
        -- Not FAF's upgrade presets (`uel0301_Engineer` and kin: the same
        -- support commander with its upgrades already fitted), but for
        -- the fully fitted one, Rambo.
        local preset = __blueprints[id] and __blueprints[id].EnhancementPresetAssigned
        if not preset or string.find(string.lower(id), 'rambo', 1, true) then
            local kind = Kinds[Rank(id, Kinds)]
            local group = UnitIcon(id) and (kind and KindOrder[kind] or 5) or 6
            table.insert(keyed, group .. Rank(id, Techs) .. id)
        end
    end
    table.sort(keyed)
    local groups = {}
    local last = false
    for _, key in keyed do
        local group = tonumber(string.sub(key, 1, 1))
        if group ~= last then
            last = group
            table.insert(groups, { Name = KindNames[group], Ids = {} })
        end
        table.insert(groups[table.getn(groups)].Ids, string.sub(key, 3))
    end
    return groups
end

local function Describe(id)
    local bp = __blueprints[id]
    local name = bp and (bp.Description or (bp.General and bp.General.UnitName)) or ''
    return id .. '  ' .. LOC(name)
end

-- The game's own interface (economy, score, orders, map), shown or hidden
-- with the function its cinematics use. The viewer's window isn't one of
-- its panels and stays. (Only when it changes: hiding twice would have the
-- panels remember being hidden, and stay so when shown.)
local gamemain = import('/lua/ui/game/gamemain.lua')
local GameHideUI = gamemain.HideGameUI
local function ShowInterface(on)
    if gamemain.gameUIHidden == on then
        GameHideUI(on and 'off' or 'on')
    end
end
-- The game shows its interface on its own too: as the loading screen
-- fades, a moment into the session (sooner or later than the viewer hides
-- it, by how long the session took to load), and after a cinematic. The
-- viewer's Interface button has the last word.
gamemain.HideGameUI = function(how)
    GameHideUI(how)
    ShowInterface(state.Interface)
end

-- How far out the camera sits for a unit: its box (the larger of its
-- collision box, selection box and footprint, each way) filling about a
-- third of the view, whatever its size. The zoom is the width of ground
-- across the view.
local function ZoomFor(id)
    local bp = __blueprints[id] or {}
    local foot = bp.Footprint or {}
    local x = math.max(bp.SizeX or 1, math.max((bp.SelectionSizeX or 0) * 2, foot.SizeX or 0))
    local z = math.max(bp.SizeZ or 1, math.max((bp.SelectionSizeZ or 0) * 2, foot.SizeZ or 0))
    local y = bp.SizeY or 1
    local diagonal = math.sqrt(x * x + y * y + z * z)
    return math.max(diagonal * 3, 3)
end

-- (`keepZoom`: at the zoom the camera has.)
local function Follow(keepZoom)
    if state.Follow and shown and shown.Entity then
        GetCamera('WorldCamera'):TrackEntities({ shown.Entity }, not keepZoom and ZoomFor(shown.Blueprint) or nil, 0)
    end
end

-- The sim's word that a unit is on show (or none), or where the viewer
-- stands before one is. The camera goes there at once and follows the
-- unit; both are asked again for a moment, since the camera takes neither
-- before the session's first frames are drawn, and drops a unit it can't
-- see yet. Only until the camera has moved: each ask snaps it back to where
-- the unit stood and resets the zoom (an aircraft lifting off flicked back
-- to its pad; a zoom scrolled since was lost).
-- The kind of unit last on show: a new kind faces the camera the usual way
-- again (a respawn keeps the angle the player turned it to).
local lastKind = false
local function OnShown(data)
    shown = data.Entity and data or false
    local mine = data
    -- (A build's first word names its builder, and the unit to come as
    -- `Kind`, whose site the camera goes to: `Site`.)
    local kind = data.Kind or data.Blueprint
    local turnBack = kind ~= lastKind
    lastKind = kind or lastKind
    if shown and shown.Dead then
        state.Move, state.Fire = false, false
    end
    if panel then
        if shown and panel.Levels then
            panel.Levels(shown.Blueprint)
        end
        panel.Refresh()
    end
    -- The unit a builder has started, in the builder's place: the camera
    -- is there already, at the zoom the player left it. (Unless the
    -- builder's word never came: a builder starting in the tick it was
    -- made sends both at once, and only the last reaches here.)
    if data.KeepZoom and not turnBack then
        Follow(true)
        return
    end
    ForkThread(function()
        -- Where the camera looked before the first ask: once it has moved,
        -- it took it. (Not the unit's own position: for one in the air the
        -- focus rests on the ground along the view line, short of it.)
        local before = false
        for _, wait in { 0, 0.1, 0.2, 0.3, 0.5, 1 } do
            if wait > 0 then
                WaitSeconds(wait)
            end
            -- (Not once another unit is on show, or the camera was let go.)
            if (shown or mine) ~= mine or not state.Follow then
                return
            end
            local camera = GetCamera('WorldCamera')
            local f = camera:GetFocusPosition()
            local zoom = kind and ZoomFor(kind) or 30
            if before then
                -- (Or at the zoom asked for: a unit a factory builds stands
                -- where the factory did, and the focus doesn't move.)
                local dx, dz = f[1] - before[1], f[3] - before[2]
                -- (The zoom as the camera clamps it: a small unit's is
                -- closer than it goes.)
                local want = math.min(math.max(zoom, camera:GetMinZoom()), camera:GetMaxZoom())
                if dx * dx + dz * dz > 1 or math.abs(camera:GetZoom() - want) < 0.01 * want then
                    return
                end
            else
                before = { f[1], f[3] }
            end
            if mine.Position then
                -- (`Reset` drops the camera's turn; the snap that follows
                -- in the same frame puts it on the unit.)
                if turnBack then
                    camera:Reset()
                end
                camera:SnapTo(mine.Site or mine.Position, nil, zoom)
            end
            if not mine.Site then
                Follow()
            end
        end
    end)
end

local function Show(id, build)
    picked = id
    state.Move, state.Fire, state.Shield, state.BuildPaused = false, false, true, false
    Send(build and 'ViewerBuild' or 'ViewerSpawn', { Blueprint = id, Terrain = terrain })
    if panel then
        panel.Refresh()
        if panel.Picked then
            panel.Picked()
        end
    end
end

-- A text button whose label a function gives (toggles show their state),
-- greyed out while `enabled` (if given) says it doesn't apply.
local function Button(parent, label, onClick, enabled)
    local button = UIUtil.CreateButtonStd(parent, '/widgets02/small', '', 11)
    button.Relabel = function()
        button.label:SetText(type(label) == 'function' and label() or label)
        if enabled then
            local on = enabled() and true or false
            if on ~= not button:IsDisabled() then
                if on then button:Enable() else button:Disable() end
            end
        end
    end
    button.OnClick = function(self)
        onClick()
        parent.Refresh()
    end
    button.Relabel()
    table.insert(parent.buttons, button)
    return button
end

local function OnOff(name, on)
    return name .. (on and ': on' or ': off')
end

local function Dropdown(parent, items, selected, onPick)
    local combo = Combo(parent, 12, 10, nil, nil, 'UI_Tab_Rollover_01', 'UI_Tab_Click_01')
    combo.Width:Set(306)
    local labels = {}
    for i, item in items do
        labels[i] = item[1]
    end
    combo:AddItems(labels, selected)
    combo.OnClick = function(self, index, text)
        onPick(index, items[index][2])
    end
    return combo
end

local function Heading(parent, text)
    local title = UIUtil.CreateText(parent, text, 14, UIUtil.titleFont)
    title:SetColor('FFE0E8F0')
    return title
end

-- Builds the panel (once), and shows `unit` if one is given.
function Create(unit)
    if panel then
        return panel
    end
    local options = import('/lua/user/prefs.lua').GetFromCurrentProfile('options') or {}
    local parent = GetFrame(0)
    -- Two of the game's own windows (frame and title bar), pinned to the
    -- screen's sides: the units on the left, the controls on the right.
    -- Each has the game's side tab at the screen edge, as its own panels
    -- do, which slides it off the screen and back. (Neither closes: the
    -- session would have no way to pick a unit.)
    local sides = {}
    -- (`pref`: the window's key in the profile, which the game's windows
    -- need; a place saved there is overridden.)
    local function Open(title, pref, place, side)
        -- (Its first place in plain numbers: the window scales them. Then
        -- the bottom may follow the screen.)
        local bottom = type(place.Bottom) == 'function' and place.Bottom() or place.Bottom
        local window = Window(parent, title, nil, false, false, true, true, pref, { Left = place.Left, Top = place.Top, Right = place.Right, Bottom = bottom })
        local width = place.Right - place.Left
        window.Top:Set(place.Top)
        window.Bottom:Set(place.Bottom)
        window.Depth:Set(function() return parent.Depth() + 500 end)
        window.OnClose = function(self) end
        if window._closeBtn then
            window._closeBtn:Hide()
        end
        -- How far out it is: 0 in place, 1 off the screen. The right one
        -- keeps its distance from the screen's right edge as the game's
        -- window is resized.
        local out = 0
        local margin = parent.Right() - place.Right
        local function Place()
            local o = out
            if side == 'left' then
                window.Left:Set(place.Left - o * (place.Right + 4))
            else
                window.Left:Set(function() return parent.Right() - margin - width + o * (width + margin + 4) end)
            end
            window.Right:Set(function() return window.Left() + width end)
        end
        Place()
        local dir = side == 'left' and '/game/tab-l-btn/' or '/game/tab-r-btn/'
        local tab = Checkbox(parent,
            UIUtil.UIFile(dir .. 'tab-close_btn_up.dds'), UIUtil.UIFile(dir .. 'tab-open_btn_up.dds'),
            UIUtil.UIFile(dir .. 'tab-close_btn_over.dds'), UIUtil.UIFile(dir .. 'tab-open_btn_over.dds'),
            UIUtil.UIFile(dir .. 'tab-close_btn_dis.dds'), UIUtil.UIFile(dir .. 'tab-open_btn_dis.dds'))
        if side == 'left' then
            LayoutHelpers.AtLeftIn(tab, parent, -3)
        else
            LayoutHelpers.AtRightIn(tab, parent, -3)
        end
        tab.Top:Set(place.Top + 22)
        tab.Depth:Set(function() return window.Depth() + 10 end)
        local goal = 0
        local function Slide(away, now)
            goal = away and 1 or 0
            tab:SetCheck(away, true)
            if now then
                out = goal
                Place()
                return
            end
            -- At the speed of the game's own (1000 pixels a second).
            window:SetNeedsFrameUpdate(true)
            window.OnFrame = function(self, delta)
                local step = delta * 1000 / (place.Right + 4)
                out = goal > out and math.min(out + step, goal) or math.max(out - step, goal)
                Place()
                if out == goal then
                    self:SetNeedsFrameUpdate(false)
                end
            end
        end
        tab.OnCheck = function(self, checked)
            PlaySound(Sound({ Cue = checked and 'UI_Score_Window_Close' or 'UI_Score_Window_Open', Bank = 'Interface' }))
            Slide(checked)
        end
        table.insert(sides, {
            Away = function() return goal == 1 end,
            Slide = Slide,
            Tab = tab,
        })
        return window:GetClientGroup()
    end
    local right = parent.Right() - 10
    -- The units window runs the height of the screen: the rows that fit
    -- under its title bar, the faction icons and above the name, as many
    -- as the game's window has room for now (the grid shows as many rows
    -- as its height holds, and lays itself out again when that changes).
    local function Rows()
        return math.max(math.floor((parent.Height() - 20 - Foot - 132) / Cell), 3)
    end
    local units = Open('Units', 'model_viewer_units', { Left = 10, Top = 10, Right = 346, Bottom = function() return 10 + 132 + Rows() * Cell end }, 'left')
    panel = Open('Model Viewer', 'model_viewer_controls', { Left = right - 336, Top = 10, Right = right, Bottom = 534 }, 'right')
    panel.buttons = {}
    panel.Refresh = function()
        for _, button in panel.buttons do
            button.Relabel()
        end
    end

    -- The factions, by their icons (the game's own table, so a mod's
    -- faction is there too).
    local factions = {}
    for _, f in import('/lua/factions.lua').Factions do
        if f.Category and categories[f.Category] then
            table.insert(factions, f)
        end
    end
    local grid = Grid(units, Cell, Cell)
    -- The wheel scrolls the list a row a notch (a grid doesn't on its own).
    -- A trackpad sends a gesture as many fractions of a notch: they add up,
    -- a row each time they make a whole one.
    local wheel = 0
    local function Wheel(event)
        wheel = wheel + (event.WheelRotation or 0) / math.abs(event.WheelDelta or 1)
        while math.abs(wheel) >= 1 do
            local up = wheel > 0
            grid:ScrollLines('Vert', up and -1 or 1)
            wheel = wheel + (up and -1 or 1)
        end
        return true
    end
    grid.HandleEvent = function(self, event)
        if event.Type == 'WheelRotation' then
            return Wheel(event)
        end
    end
    local name = UIUtil.CreateText(units, '', 12, UIUtil.bodyFont)
    local faction = factions[1] and factions[1].Category
    local cells = {}
    local function Name(id)
        name:SetText(id and Describe(id) or (picked and Describe(picked) or 'Pick a unit'))
    end
    local function Tint()
        for id, cell in cells do
            cell:SetSolidColor(id == picked and 'FF5F8FAF' or '40000000')
        end
    end
    -- A faction's units as a grid of their icons: each kind under a row
    -- with its name.
    local function Fill()
        grid:DeleteAndDestroyAll(true)
        cells = {}
        local groups = Units(faction)
        local total = 0
        for _, group in groups do
            total = total + 1 + math.ceil(table.getn(group.Ids) / Columns)
        end
        grid:AppendCols(Columns, true)
        grid:AppendRows(math.max(total, 1), true)
        local at = 0
        for _, group in groups do
            at = at + 1
            local head = Bitmap(grid)
            head:SetSolidColor('00000000')
            head.Width:Set(Cell - 2)
            head.Height:Set(Cell - 2)
            head:DisableHitTest()
            local title = UIUtil.CreateText(head, group.Name, 14, UIUtil.titleFont)
            title:SetColor('FFE0E8F0')
            LayoutHelpers.AtLeftIn(title, head, 2)
            LayoutHelpers.AtBottomIn(title, head, 4)
            title:DisableHitTest()
            grid:SetItem(head, 1, at, true)
            for i, id in group.Ids do
                local unit = id
                local cell = Bitmap(grid)
                cell.Width:Set(Cell - 2)
                cell.Height:Set(Cell - 2)
                local icon = Bitmap(cell, UnitIcon(unit) or UIUtil.UIFile('/icons/units/default_icon.dds'))
                icon.Width:Set(Cell - 6)
                icon.Height:Set(Cell - 6)
                LayoutHelpers.AtCenterIn(icon, cell)
                icon:DisableHitTest()
                cell.HandleEvent = function(self, event)
                    if event.Type == 'MouseEnter' then
                        Name(unit)
                    elseif event.Type == 'MouseExit' then
                        Name()
                    elseif event.Type == 'WheelRotation' then
                        return Wheel(event)
                    elseif event.Type == 'ButtonPress' then
                        Show(unit)
                        Tint()
                        Name()
                        return true
                    end
                end
                cells[unit] = cell
                grid:SetItem(cell, math.mod(i - 1, Columns) + 1, at + math.floor((i - 1) / Columns) + 1, true)
            end
            at = at + math.ceil(table.getn(group.Ids) / Columns)
        end
        grid:EndBatch()
        Tint()
    end
    local row = {}
    local function Mark()
        for i, f in factions do
            row[i].back:SetSolidColor(f.Category == faction and 'FF5F8FAF' or '00000000')
        end
    end
    for i, f in factions do
        local this = f
        local back = Bitmap(units)
        back.Width:Set(44)
        back.Height:Set(44)
        if i == 1 then
            LayoutHelpers.AtLeftTopIn(back, units, 8, 8)
        else
            LayoutHelpers.RightOf(back, row[i - 1].back, 4)
        end
        -- (The 60-pixel one: the small one is 18.)
        local icon = Bitmap(back, UIUtil.UIFile(this.LargeIcon or this.Icon or this.SmallIcon))
        icon.Width:Set(40)
        icon.Height:Set(40)
        LayoutHelpers.AtCenterIn(icon, back)
        icon:DisableHitTest()
        back.HandleEvent = function(self, event)
            if event.Type == 'MouseEnter' then
                name:SetText(LOC(this.DisplayName))
            elseif event.Type == 'MouseExit' then
                Name()
            elseif event.Type == 'ButtonPress' then
                faction = this.Category
                Mark()
                Fill()
                return true
            end
        end
        row[i] = { back = back }
    end
    grid.Width:Set(Columns * Cell)
    grid.Height:Set(function() return Rows() * Cell end)
    LayoutHelpers.AtLeftTopIn(grid, units, 8, 60)
    UIUtil.CreateVertScrollbarFor(grid)
    LayoutHelpers.Below(name, grid, 4)
    Mark()
    Fill()
    Name()
    -- (A unit shown from elsewhere: `--viewer-unit`, Respawn, Build.)
    panel.Picked = function()
        Tint()
        Name()
    end

    -- The ground it stands on.
    local terrains = { { 'Terrain: land or sea, by unit', 'auto' }, { 'Terrain: land', 'land' }, { 'Terrain: sea', 'sea' } }
    local ground = Dropdown(panel, terrains, 1, function(index, key)
        terrain = key
        if picked then
            Show(picked)
        end
    end)
    LayoutHelpers.AtLeftTopIn(ground, panel, 8, 8)

    -- Its states.
    local states = Heading(panel, 'State')
    LayoutHelpers.Below(states, ground, 8)
    -- Whether the unit on show (alive, finished) can do `what`, as the sim
    -- reports it; nil `what`: anything at all.
    local function Can(what)
        if not shown or shown.Dead or shown.Building then
            return false
        end
        return not what or (shown.Can and shown.Can[what])
    end
    local move = Button(panel, function() return OnOff('Move', state.Move) end, function()
        state.Move = not state.Move
        state.Fire = false
        Send('ViewerMove', { On = state.Move })
    end, function() return Can('Move') end)
    LayoutHelpers.Below(move, states, 2)
    local fire = Button(panel, function() return OnOff('Fire', state.Fire) end, function()
        state.Fire = not state.Fire
        state.Move = false
        Send('ViewerFire', { On = state.Fire, Target = Target, SeaTarget = SeaTarget, AirTarget = AirTarget })
    end, function() return Can('Fire') end)
    LayoutHelpers.RightOf(fire, move, 2)
    -- (Plain 'Shield' on a unit without one.)
    local shield = Button(panel, function() return Can('Shield') and OnOff('Shield', state.Shield) or 'Shield' end, function()
        state.Shield = not state.Shield
        Send('ViewerShield', { On = state.Shield })
    end, function() return Can('Shield') end)
    LayoutHelpers.Below(shield, move, 2)
    local stun = Button(panel, 'Stun', function() Send('ViewerStun') end, function() return Can() end)
    LayoutHelpers.RightOf(stun, shield, 2)
    local kill = Button(panel, 'Kill', function()
        state.Move, state.Fire = false, false
        Send('ViewerKill')
    end, function() return Can() end)
    LayoutHelpers.Below(kill, shield, 2)
    local respawn = Button(panel, 'Respawn', function()
        if picked then
            Show(picked)
        end
    end, function() return picked end)
    LayoutHelpers.RightOf(respawn, kill, 2)
    -- Built as in a game, by a factory or an engineer of its faction.
    local build = Button(panel, 'Build', function()
        if picked then
            Show(picked, true)
        end
    end, function() return picked and shown and shown.Can and shown.Can.Build end)
    LayoutHelpers.Below(build, kill, 2)
    local hold = Button(panel, function() return state.BuildPaused and 'Resume build' or 'Pause build' end, function()
        state.BuildPaused = not state.BuildPaused
        Send('ViewerBuildPause', { On = state.BuildPaused })
    end, function() return shown and shown.Building and not shown.Dead end)
    LayoutHelpers.RightOf(hold, build, 2)
    -- On the surface or under the water, for a unit that can dive: as the
    -- sim reports it, so it changes once the dive or the surfacing is done.
    -- (Plain 'Dive' on a unit that can't.)
    local dive = Button(panel, function()
        if not Can('Dive') then
            return 'Dive'
        end
        return shown.Submerged and 'Depth: submerged' or 'Depth: surface'
    end, function()
        Send('ViewerDive', { On = not shown.Submerged })
    end, function() return Can('Dive') end)
    LayoutHelpers.Below(dive, build, 2)

    -- The graphics settings, as the options' console commands.
    local graphics = Heading(panel, 'Graphics')
    LayoutHelpers.Below(graphics, dive, 8)
    local looks = { { 'Shading: follow game data', 'auto' }, { 'Shading: original game', 'classic' }, { 'Shading: FAF', 'faf' }, { 'Shading: LOUD', 'loud' } }
    local lookAt = 1
    for i, l in looks do
        if l[2] == options.graphics_look then
            lookAt = i
        end
    end
    local look = Dropdown(panel, looks, lookAt, function(index, key) Console('eng_GraphicsLook ' .. key) end)
    LayoutHelpers.Below(look, graphics, 4)
    local fidelities = { { 'Fidelity: low', 0 }, { 'Fidelity: medium', 1 }, { 'Fidelity: high', 2 } }
    local fidelity = Dropdown(panel, fidelities, math.min(math.max(tonumber(options.fidelity) or 1, 0), 2) + 1, function(index, key) Console('graphics_Fidelity ' .. key) end)
    LayoutHelpers.Below(fidelity, look, 4)
    local shadowLevels = { { 'Shadows: off', 0 }, { 'Shadows: low', 1 }, { 'Shadows: medium', 2 }, { 'Shadows: high', 3 } }
    local shadows = Dropdown(panel, shadowLevels, math.min(math.max(tonumber(options.shadow_quality) or 1, 0), 3) + 1, function(index, key) Console('shadow_Fidelity ' .. key) end)
    LayoutHelpers.Below(shadows, fidelity, 4)
    -- Texture Detail: the mip levels textures load without (0 high, 2 low).
    local textureLevels = { { 'Textures: high', 0 }, { 'Textures: medium', 1 }, { 'Textures: low', 2 } }
    local textures = Dropdown(panel, textureLevels, math.min(math.max(tonumber(options.texture_level) or 1, 0), 2) + 1, function(index, key) Console('ren_MipSkipLevels ' .. key) end)
    LayoutHelpers.Below(textures, shadows, 4)
    -- The level of detail every mesh draws at: its own for the camera's
    -- distance, or one of the levels the unit on show has (its blueprint's
    -- `Display.Mesh.LODs`; refilled for each unit, a level it lacks becoming
    -- its last).
    local levels = { { 'Detail: by distance', 'auto' } }
    local lod = 'auto'
    local detail = Dropdown(panel, levels, 1, function(index, key)
        lod = key
        Console('eng_ForceLOD ' .. key)
    end)
    LayoutHelpers.Below(detail, textures, 4)
    panel.Levels = function(id)
        local bp = __blueprints[id] or {}
        local mesh = bp.Display and bp.Display.Mesh
        local count = mesh and mesh.LODs and table.getn(mesh.LODs) or 0
        if count < 1 then
            count = 4
        end
        for i = table.getn(levels), 2, -1 do
            table.remove(levels, i)
        end
        for i = 0, count - 1 do
            table.insert(levels, { 'Detail: LOD ' .. i, i })
        end
        if lod ~= 'auto' and lod > count - 1 then
            lod = count - 1
            Console('eng_ForceLOD ' .. lod)
        end
        local labels = {}
        for i, item in levels do
            labels[i] = item[1]
        end
        detail:ClearItems()
        detail:AddItems(labels, lod == 'auto' and 1 or lod + 2)
    end
    if shown and shown.Blueprint then
        panel.Levels(shown.Blueprint)
    end
    state.Bloom = (tonumber(options.bloom_render) or 0) > 0
    local bloom = Button(panel, function() return OnOff('Bloom', state.Bloom) end, function()
        state.Bloom = not state.Bloom
        Console('ren_bloom ' .. (state.Bloom and 1 or 0))
    end)
    LayoutHelpers.Below(bloom, detail, 4)

    -- The camera and the clock.
    local follow = Button(panel, function() return OnOff('Follow', state.Follow) end, function()
        state.Follow = not state.Follow
        Follow()
    end)
    LayoutHelpers.RightOf(follow, bloom, 2)
    local pause = Button(panel, function() return state.Paused and 'Resume' or 'Pause' end, function()
        state.Paused = not state.Paused
        if state.Paused then
            SessionRequestPause()
        else
            SessionResume()
        end
    end)
    LayoutHelpers.Below(pause, bloom, 2)
    local interface = Button(panel, function() return OnOff('Interface', state.Interface) end, function()
        state.Interface = not state.Interface
        ShowInterface(state.Interface)
    end)
    LayoutHelpers.RightOf(interface, pause, 2)
    -- Back to the main menu, as the game's own menu's exit.
    local exit = Button(panel, 'Exit', function() ExitGame() end)
    LayoutHelpers.Below(exit, pause, 2)
    -- A screenshot of the unit: the viewer's windows and tabs, and the
    -- unit's health bars, out of it for the frame (the engine's
    -- `Dump_Frame`, Ctrl-F, into the game's screenshots folder; the chat
    -- names the file).
    local shooting = false
    local shot = Button(panel, 'Screenshot', function()
        if shooting then
            return
        end
        shooting = true
        ForkThread(function()
            local were = {}
            for i, side in sides do
                were[i] = side.Away()
                side.Slide(true, true)
                side.Tab:Hide()
            end
            -- (Toggled, and toggled back after: as the player had them.)
            Console('UI_RenderUnitBars')
            -- (A frame drawn without them first.)
            WaitSeconds(0.1)
            Console('Dump_Frame')
            WaitSeconds(0.2)
            Console('UI_RenderUnitBars')
            for i, side in sides do
                side.Tab:Show()
                side.Slide(were[i], true)
            end
            shooting = false
        end)
    end)
    LayoutHelpers.RightOf(shot, exit, 2)
    -- The camera stays on the unit while what it fired flies (a launcher's
    -- camera otherwise goes with its missile).
    Console('eng_CameraFollowsProjectiles false')
    -- Space and the mouse turn the camera about the unit at any zoom, and
    -- it stays turned when Space is let go (the game's `cam_Free`, FAF's
    -- Ctrl-V; a game's options set it again at its start).
    Console('cam_Free on')

    -- The viewer starts with the game's interface out of the way.
    ShowInterface(false)

    -- The sim reports the unit on show.
    if rawget(_G, 'AddOnSyncHashedCallback') then
        AddOnSyncHashedCallback(OnShown, 'ModelViewer', 'modelviewer')
    else
        local base = rawget(_G, 'OnSync')
        rawset(_G, 'OnSync', function()
            base()
            if Sync.ModelViewer then
                OnShown(Sync.ModelViewer)
            end
        end)
    end

    if unit then
        Show(string.lower(unit))
    else
        Send('ViewerHello')
    end
    return panel
end
