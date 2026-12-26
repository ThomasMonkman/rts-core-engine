-- The model viewer's sim half (`--model-viewer`, `render/viewer.rs`): one
-- unit on show for army 1, put through its states by the viewer window's
-- `SimCallback`s. It runs the real sim, since firing, shields and
-- death-to-wreck come from the unit's own script, not from its mesh.
--
-- The callbacks are added in front of the game's (`DoCallback` is looked up
-- in the module each call), so the same file serves FAF's, LOUD's and the
-- base game's Lua.

local shown = false
-- What the unit on show fires at (`ViewerFire`).
local targets = {}
-- What is building the unit on show (`ViewerBuild`), if anything.
local builder = false
-- What a unit can do, for the panel's buttons (defined below the weapon
-- rules it shares with `ViewerFire`).
local Can
-- The last `Sync.ModelViewer` report: a change to the unit on show sends it
-- again with that change.
local reported = false
local function Report(fields)
    local r = {}
    for k, v in reported or {} do
        r[k] = v
    end
    for k, v in fields do
        r[k] = v
    end
    reported = r
    Sync.ModelViewer = r
end

-- Fills the army's storage, with room for 10 million of each.
-- (`__engine_SetStorage`, not `GiveStorage`: like moho's, each
-- `GiveStorage` call replaces the last, so mass then energy left no extra
-- mass room, and a dear unit's build stalled once the builder's own
-- storage ran dry: a Titan at two thirds.)
local function Stock(brain)
    brain:__engine_SetStorage('MASS', 10000000)
    brain:__engine_SetStorage('ENERGY', 10000000)
    brain:GiveResource('MASS', 10000000)
    brain:GiveResource('ENERGY', 10000000)
end

local function Alive(u)
    return u and not u.Dead and not u:BeenDestroyed()
end

-- Where units stand: on land at army 1's start, which every map keeps
-- clear, and at sea on the open water nearest it (none on a dry map).
local land = false
local sea = false
-- Where the unit on show stands.
local place = false

local function Depth(x, z)
    return GetSurfaceHeight(x, z) - GetTerrainHeight(x, z)
end

-- How far the water runs from (x, z) each way before it shallows: the
-- least of the four, up to 160.
local function OpenWater(x, z)
    local sx, sz = ScenarioInfo.size[1], ScenarioInfo.size[2]
    local least = 160
    for _, way in { { 1, 0 }, { -1, 0 }, { 0, 1 }, { 0, -1 } } do
        local reach = 0
        for d = 16, 160, 16 do
            local px, pz = x + way[1] * d, z + way[2] * d
            if px < 8 or pz < 8 or px > sx - 8 or pz > sz - 8 or Depth(px, pz) < 3 then
                break
            end
            reach = d
        end
        least = math.min(least, reach)
    end
    return least
end

local function FindPlaces()
    local lx, lz = ArmyBrains[1]:GetArmyStartPos()
    land = { lx, lz }
    local sx, sz = ScenarioInfo.size[1], ScenarioInfo.size[2]
    -- The water with the most room all round (a battleship's targets
    -- stand a hundred out, and must float); of those alike, the nearest.
    local best, bestRoom = false, 0
    for x = 48, sx - 48, 16 do
        for z = 48, sz - 48, 16 do
            if Depth(x, z) >= 4 then
                local room = OpenWater(x, z)
                local d = VDist2(x, z, lx, lz)
                if room >= 32 and (room > bestRoom or (room == bestRoom and d < best)) then
                    best, bestRoom = d, room
                    sea = { x, z }
                end
            end
        end
    end
end

-- Whether a structure's `BuildOnLayerCaps` put it on water only. As the
-- game leaves it once the blueprint is registered: one layer's name
-- ('Water'), or for several their bits as a number (Land 1, Seabed 2,
-- Sub 4, Water 8, Air 16); as the blueprint file has it, a table of flags.
local function WaterOnly(caps)
    if type(caps) == 'table' then
        return (caps.LAYER_Water or caps.LAYER_Sub or caps.LAYER_Seabed) and not caps.LAYER_Land and true or false
    end
    if caps == 'Water' or caps == 'Sub' or caps == 'Seabed' then
        return true
    end
    local bits = tonumber(caps)
    if bits then
        bits = math.mod(bits, 16)
        return bits >= 2 and math.mod(bits, 2) == 0
    end
    return false
end

-- Whether a unit belongs on the water: ships and submarines, structures
-- that are only built there, and aircraft with anti-navy weapons.
local function IsNaval(bp)
    local physics = bp.Physics or {}
    if physics.MotionType == 'RULEUMT_Water' or physics.MotionType == 'RULEUMT_SurfacingSub' then
        return true
    end
    if physics.MotionType == 'RULEUMT_None' then
        return WaterOnly(physics.BuildOnLayerCaps)
    end
    -- An aircraft that attacks ships (a torpedo bomber) flies over the
    -- water, where its targets are.
    if physics.MotionType == 'RULEUMT_Air' then
        for _, w in bp.Weapon or {} do
            if w.RangeCategory == 'UWRC_AntiNavy' then
                return true
            end
        end
    end
    return false
end

-- The terrain a unit is shown on: the one asked for ('land' or 'sea'),
-- else by the unit.
local function TerrainFor(bp, asked)
    local terrain = asked
    if terrain ~= 'land' and terrain ~= 'sea' then
        terrain = IsNaval(bp) and 'sea' or 'land'
    end
    if terrain == 'sea' and not sea then
        WARN('model viewer: this map has no open water')
        terrain = 'land'
    end
    return terrain
end

local function Centre()
    local at = place or land
    return at[1], at[2]
end

-- Bumped by `ClearTargets`: a launcher's thread stops once it has changed.
local volley = 0

local function ClearTargets()
    volley = volley + 1
    for _, t in targets do
        if Alive(t) then
            t:Destroy()
        end
    end
    targets = {}
end

-- Removes the wrecks left where units were shown.
local function ClearWrecks()
    for _, at in { land, sea } do
        if at then
            for _, r in GetReclaimablesInRect(Rect(at[1] - 60, at[2] - 60, at[1] + 60, at[2] + 60)) or {} do
                if IsProp(r) and (r.IsWreckage or r.AssociatedBP) and not r:BeenDestroyed() then
                    r:Destroy()
                end
            end
        end
    end
end

local function Clear()
    reported = false
    Sync.ModelViewer = {}
    ClearWrecks()
    if Alive(builder) then
        builder:Destroy()
    end
    builder = false
    ClearTargets()
    if Alive(shown) then
        shown:Destroy()
    end
    shown = false
    -- And whatever else the unit made: what an egg hatched into (the
    -- Megalith's), drones, what a factory let out. The viewer's army has
    -- nothing of its own.
    for _, u in ArmyBrains[1]:GetListOfUnits(categories.ALLUNITS, false) or {} do
        if not u:BeenDestroyed() then
            u:Destroy()
        end
    end
end

-- Reports whether `unit` is under the water, each time that changes, while
-- it is on show: it can be made submerged (a submarine, the Seraphim
-- destroyer), and dives and surfaces in its own time (`ViewerDive`).
local function WatchLayer(unit)
    ForkThread(function()
        local under = nil
        while Alive(unit) and shown == unit do
            local now = unit:GetCurrentLayer() == 'Sub'
            if now ~= under then
                under = now
                -- (At the zoom the camera has.)
                Report({ Submerged = now, KeepZoom = true })
            end
            WaitTicks(2)
        end
    end)
end

local Viewer = {}

-- Replaces the unit on show with one of `data.Blueprint`.
function Viewer.ViewerSpawn(data)
    Clear()
    local id = string.lower(tostring(data.Blueprint))
    if not __blueprints[id] then
        WARN('model viewer: no unit blueprint ' .. id)
        return
    end
    local terrain = TerrainFor(__blueprints[id], data.Terrain)
    place = terrain == 'sea' and sea or land
    local x, z = Centre()
    shown = CreateUnitHPR(id, ArmyBrains[1].Name, x, GetSurfaceHeight(x, z), z, 0, 0, 0)
    -- The panel follows it (`/lua/ui/game/modelviewer.lua`).
    Report({ Entity = shown:GetEntityId(), Blueprint = id, Terrain = terrain, Position = shown:GetPosition(), Can = Can(id), Building = false, Dead = false, KeepZoom = false })
    LOG('model viewer: showing ' .. id .. ' as entity ' .. tostring(shown:GetEntityId()))
    WatchLayer(shown)
end

-- A unit that can build `id`: of its faction, a factory for a mobile unit
-- and an engineer for a structure where there is one, the first by id.
local function BuilderFor(id)
    local bp = __blueprints[id]
    local faction = bp.General and bp.General.FactionName
    local structure = bp.Physics and bp.Physics.MotionType == 'RULEUMT_None'
    local candidates = {}
    for bid, b in __blueprints do
        local cats = b.Economy and b.Economy.BuildableCategory
        if cats and b.BlueprintId == bid and bid ~= id and b.General and b.General.FactionName == faction and b.Physics then
            for _, cat in cats do
                if EntityCategoryContains(ParseEntityCategory(cat), id) then
                    local mobile = b.Physics.MotionType ~= 'RULEUMT_None'
                    -- Preferred kind first (among the mobile ones a plain
                    -- engineer before a commander or a drone), then by id.
                    local rank = (mobile == structure) and 1 or 3
                    if mobile and EntityCategoryContains(categories.ENGINEER - categories.COMMAND - categories.SUBCOMMANDER - categories.POD, bid) then
                        rank = rank - 1
                    end
                    table.insert(candidates, rank .. bid)
                    break
                end
            end
        end
    end
    table.sort(candidates)
    return candidates[1] and string.sub(candidates[1], 2)
end

-- Builds a unit of `data.Blueprint` as a game does, in about ten seconds:
-- by a factory or an engineer of its faction, so the build effects and the
-- unit's look while unfinished are its own. `ViewerBuildPause` holds it.
function Viewer.ViewerBuild(data)
    Clear()
    local id = string.lower(tostring(data.Blueprint))
    local bp = __blueprints[id]
    if not bp then
        WARN('model viewer: no unit blueprint ' .. id)
        return
    end
    local by = BuilderFor(id)
    if not by then
        WARN('model viewer: nothing builds ' .. id .. ': shown finished')
        Viewer.ViewerSpawn(data)
        return
    end
    local terrain = TerrainFor(bp, data.Terrain)
    place = terrain == 'sea' and sea or land
    local x, z = Centre()
    local brain = ArmyBrains[1]
    Stock(brain)
    local mobile = __blueprints[by].Physics.MotionType ~= 'RULEUMT_None'
    -- An engineer stands beside the site; a factory builds on itself.
    local bx = mobile and (x - 8) or x
    builder = CreateUnitHPR(by, brain.Name, bx, GetSurfaceHeight(bx, z), z, 0, 0, 0)
    builder:SetBuildRate(math.max((bp.Economy and bp.Economy.BuildTime or 100) / 10, 1))
    if mobile then
        IssueBuildMobile({ builder }, { x, GetSurfaceHeight(x, z), z }, id, {})
    else
        IssueBuildFactory({ builder }, id, 1)
    end
    LOG('model viewer: ' .. by .. ' builds ' .. id)
    -- The panel has the builder until its unit is there; the camera looks
    -- at the site, framed for the unit to come (`Site`, `Kind`), not at
    -- an engineer walking up.
    -- (What it can do: the unit being built's, for the panel.)
    Report({ Entity = builder:GetEntityId(), Blueprint = by, Terrain = terrain, Position = builder:GetPosition(), Site = { x, GetSurfaceHeight(x, z), z }, Kind = id, Can = Can(id), Building = true, Dead = false, KeepZoom = false })
    local mine = builder
    ForkThread(function()
        -- Until the builder has its unit (an engineer walks up first).
        while Alive(mine) and builder == mine and not Alive(mine.UnitBeingBuilt) do
            WaitTicks(2)
        end
        if Alive(mine) and builder == mine then
            shown = mine.UnitBeingBuilt
            -- (At the zoom the camera has: the player may have scrolled
            -- while the builder walked up.)
            Report({ Entity = shown:GetEntityId(), Blueprint = id, Position = shown:GetPosition(), Site = false, Kind = false, KeepZoom = true })
            -- Finished: the panel's state buttons are the unit's again.
            local unit = shown
            while Alive(unit) and shown == unit and unit:GetFractionComplete() < 1 do
                WaitTicks(2)
            end
            if Alive(unit) and shown == unit then
                Report({ Building = false })
                WatchLayer(unit)
            end
        end
    end)
end

function Viewer.ViewerBuildPause(data)
    if Alive(builder) then
        builder:SetPaused(data.On and true or false)
    end
end

-- The windows have opened: where to look until a unit is picked.
function Viewer.ViewerHello()
    local x, z = land[1], land[2]
    Sync.ModelViewer = { Position = { x, GetSurfaceHeight(x, z), z } }
end

function Viewer.ViewerClear()
    Clear()
end

-- Dies as in a game: its death animation, then its wreck.
function Viewer.ViewerKill()
    if Alive(shown) then
        shown:Kill()
        Report({ Dead = true, KeepZoom = true })
    end
end

-- What a weapon shoots at: 'air', 'navy' or 'ground'; nil for one that
-- isn't fired at a target (counter-measures, the blast it dies with).
local function WeaponKind(w)
    if not w.MaxRadius or w.MaxRadius <= 0 or w.RangeCategory == 'UWRC_Countermeasure' or w.Label == 'DeathWeapon' or w.Label == 'DeathImpact' then
        return nil
    end
    if w.RangeCategory == 'UWRC_AntiAir' then
        return 'air'
    elseif w.RangeCategory == 'UWRC_AntiNavy' then
        return 'navy'
    end
    return 'ground'
end

-- How far out from (x, z) along `way` a target can stand on the map (8 in
-- from its edge): `d`, or less where the edge is nearer; nil where that is
-- nearer than `least`.
local function Fit(x, z, way, d, least)
    local size = { ScenarioInfo.size[1], ScenarioInfo.size[2] }
    local at = { x, z }
    for axis = 1, 2 do
        local step = way[axis]
        if step > 0 then
            d = math.min(d, (size[axis] - 8 - at[axis]) / step)
        elseif step < 0 then
            d = math.min(d, (at[axis] - 8) / -step)
        end
    end
    if d < least then
        return nil
    end
    return d
end

-- The reach of a weapon that shoots down tactical missiles (a TMD's), nil
-- for a unit without one.
local function TacticalDefence(bp)
    for _, w in bp.Weapon or {} do
        local only = w.TargetRestrictOnlyAllow
        if w.RangeCategory == 'UWRC_Countermeasure' and type(only) == 'string' and string.find(string.upper(only), 'TACTICAL', 1, true)
            and w.MaxRadius and w.MaxRadius > 0 then
            return w.MaxRadius
        end
    end
end

-- What the unit `id` can do (the panel greys out the rest): Fire, by the
-- rules `ViewerFire` places targets by; Shield, a shield of its own (not
-- one an enhancement adds); Move, mobile; Dive, it can go under the water
-- and back (its blueprint's `RULEUCC_Dive`); Build, something builds it.
-- Whether `General.CommandCaps` has `RULEUCC_Dive`. As the game leaves it
-- once the blueprint is registered: one order's name, or for several their
-- bits as a number (Dive is bit 19); as the blueprint file has it, a table
-- of flags.
local function CanDive(caps)
    if type(caps) == 'table' then
        return caps.RULEUCC_Dive and true or false
    end
    if caps == 'RULEUCC_Dive' then
        return true
    end
    local bits = tonumber(caps)
    return bits and math.mod(math.floor(bits / 524288), 2) == 1 or false
end

local can = {}
Can = function(id)
    if can[id] then
        return can[id]
    end
    local bp = __blueprints[id] or {}
    local fire = TacticalDefence(bp) and true or false
    for _, w in bp.Weapon or {} do
        if WeaponKind(w) then
            fire = true
        end
    end
    local shield = bp.Defense and bp.Defense.Shield
    local motion = bp.Physics and bp.Physics.MotionType
    can[id] = {
        Fire = fire,
        Shield = shield and (shield.ShieldSize or 0) > 0 or false,
        Move = motion ~= nil and motion ~= 'RULEUMT_None',
        Dive = CanDive(bp.General and bp.General.CommandCaps),
        Build = BuilderFor(id) and true or false,
    }
    return can[id]
end

-- For a unit that shoots down tactical missiles: a launcher of army 2 to
-- the north (south where the map ends), kept loaded and firing one after
-- another at the ground just past the unit, so its missiles fly into
-- the defence's reach.
local function Missiles(x, z, reach, id)
    if not __blueprints[id] then
        WARN('model viewer: no missile launcher ' .. id)
        return
    end
    local way = { 0, -1 }
    local out = Fit(x, z, way, 80, 40)
    if not out then
        way = { 0, 1 }
        out = Fit(x, z, way, 80, 40) or 80
    end
    local lx, lz = x + way[1] * out, z + way[2] * out
    local t = CreateUnitHPR(id, ArmyBrains[2].Name, lx, GetSurfaceHeight(lx, lz), lz, 0, 0, 0)
    t:SetCanTakeDamage(false)
    t:SetCanBeKilled(false)
    table.insert(targets, t)
    -- Aimed past the unit, half its reach on: what isn't shot down lands
    -- clear of it.
    local ax, az = x - way[1] * reach * 0.5, z - way[2] * reach * 0.5
    local mine = volley
    ForkThread(function()
        while Alive(t) and volley == mine do
            -- Loaded again once the last one is away (a launch takes a
            -- few seconds: an order cleared before then is lost).
            if t:GetTacticalSiloAmmoCount() < 1 then
                t:GiveTacticalSiloAmmo(1)
                IssueClearCommands({ t })
                IssueTactical({ t }, { ax, GetSurfaceHeight(ax, az), az })
            end
            WaitSeconds(1)
        end
    end)
end

-- Fires at targets of army 2 that take no damage: one for each kind its
-- weapons shoot at (ground, air, ships), each further than every such
-- weapon's minimum range and within every one's reach, so it fires from
-- where it stands. An aircraft is sent at the first of them, since it
-- attacks by flying at it. Off removes the targets.
function Viewer.ViewerFire(data)
    ClearTargets()
    if not Alive(shown) then
        return
    end
    IssueClearCommands({ shown })
    if not data.On then
        return
    end
    -- For each kind: the widest minimum, the shortest reach, and how many
    -- weapons there are.
    local span = {}
    for _, w in shown:GetBlueprint().Weapon or {} do
        local kind = WeaponKind(w)
        if kind then
            local s = span[kind] or { Min = 0, Max = w.MaxRadius, Count = 0 }
            s.Min = math.max(s.Min, w.MinRadius or 0)
            s.Max = math.min(s.Max, w.MaxRadius)
            s.Count = s.Count + 1
            span[kind] = s
        end
    end
    local x, z = Centre()
    -- Where each kind's targets stand: one weapon, one target (the ground
    -- one to the east and the air one to the west, either side of the unit
    -- on screen, so its weapons show in profile; a ship to the south); two,
    -- one on each side; more (turrets all round: a Fatboy, a battleship),
    -- one on each diagonal. Diagonals, not ahead and astern: a turret that
    -- takes the primary weapon's target (`PrefersPrimaryWeaponTarget`, a
    -- battleship's rear turret) can't turn to one dead ahead, and strains
    -- at its stop.
    local k = 0.7071
    local round = { { k, k }, { -k, k }, { k, -k }, { -k, -k } }
    local ways = {
        ground = { { 1, 0 }, { -1, 0 } },
        air = { { -1, 0 }, { 1, 0 } },
        navy = { { 0, 1 }, { 0, -1 } },
    }
    -- (A little to one side per kind: two kinds' targets the same way and
    -- distance out don't land on each other.)
    local aside = { ground = 0, air = 0, navy = 8 }
    local ids = {
        ground = place == sea and tostring(data.SeaTarget) or tostring(data.Target),
        air = tostring(data.AirTarget),
        navy = tostring(data.SeaTarget),
    }
    local first = false
    for _, kind in { 'ground', 'air', 'navy' } do
        local s = span[kind]
        -- (A ship to torpedo only where there is water.)
        if s and not (kind == 'navy' and place ~= sea) then
            -- Past the minimum range, well inside the reach; where those
            -- cross (a weapon that can't reach past another's minimum),
            -- the reach wins.
            local d = math.max(s.Max * 0.7, s.Min + 4)
            if d > s.Max * 0.95 then
                d = s.Max * 0.8
            end
            -- A long reach (a Mavor's 4000, a launcher's 256) on the map and
            -- in view: a hundred past the minimum range.
            d = math.min(d, s.Min + 100)
            local sides = s.Count >= 3 and 4 or math.min(s.Count, 2)
            for i = 1, sides do
                local way = sides == 4 and round[i] or ways[kind][i]
                -- On the map: nearer where the edge is in the way (no nearer
                -- than the minimum range), else the other way.
                local out = Fit(x, z, way, d, s.Min + 4)
                if not out then
                    way = { -way[1], -way[2] }
                    out = Fit(x, z, way, d, s.Min + 4)
                end
                out = out or d
                -- A ship stands on water: nearer, where the shore is in
                -- the way (no nearer than the minimum range; else none
                -- that side).
                local floats = kind == 'navy' or (kind == 'ground' and place == sea)
                while floats and out > s.Min + 4 and Depth(x + way[1] * out, z + way[2] * out) < 2 do
                    out = out - 8
                end
                local tx = x + way[1] * out + math.abs(way[2]) * aside[kind]
                local tz = z + way[2] * out + math.abs(way[1]) * aside[kind]
                if floats and Depth(tx, tz) < 2 then
                    tx = false
                end
                if tx then
                local t = CreateUnitHPR(ids[kind], ArmyBrains[2].Name, tx, GetSurfaceHeight(tx, tz), tz, 0, 0, 0)
                if kind == 'air' then
                    -- Off the ground, where anti-air can shoot it: made
                    -- landed, it stays in the air while it has a patrol.
                    -- Legs long enough to fly: between points closer than
                    -- its turning distance it hangs in place with its
                    -- velocity flipping each tick, and a weapon leading it
                    -- flips with it.
                    local y = GetSurfaceHeight(tx, tz)
                    IssuePatrol({ t }, { tx + way[2] * 15, y, tz + way[1] * 15 })
                    IssuePatrol({ t }, { tx - way[2] * 15, y, tz - way[1] * 15 })
                end
                t:SetFireState(1)
                t:SetCanTakeDamage(false)
                t:SetCanBeKilled(false)
                table.insert(targets, t)
                -- The unit's army sees it: a target past the unit's own
                -- sight (artillery's, anti-air's) is otherwise never picked.
                local ok, module = pcall(import, '/lua/sim/VizMarker.lua')
                if ok and module.VizMarker then
                    table.insert(targets, module.VizMarker({ X = tx, Z = tz, Radius = 20, LifeTime = -1, Army = 1, Omni = false, Radar = false, Vision = true, WaterVision = true }))
                end
                first = first or t
                end
            end
        end
    end
    if first and shown:GetCurrentLayer() == 'Air' then
        IssueAttack({ shown }, first)
    end
    local reach = TacticalDefence(shown:GetBlueprint())
    if reach then
        Missiles(x, z, reach, string.lower(tostring(data.MissileLauncher or 'ueb2108')))
    end
end

-- Drives a loop round where it stands (its movement animation and
-- effects); off sends it back.
function Viewer.ViewerMove(data)
    if not Alive(shown) then
        return
    end
    IssueClearCommands({ shown })
    local x, z = Centre()
    local y = GetSurfaceHeight(x, z)
    if not data.On then
        IssueMove({ shown }, { x, y, z })
        return
    end
    local r = 12
    IssueMove({ shown }, { x + r, y, z })
    IssuePatrol({ shown }, { x, y, z + r })
    IssuePatrol({ shown }, { x - r, y, z })
    IssuePatrol({ shown }, { x, y, z - r })
    IssuePatrol({ shown }, { x + r, y, z })
end

function Viewer.ViewerShield(data)
    if not Alive(shown) then
        return
    end
    if data.On then
        if shown.EnableShield then shown:EnableShield() end
    else
        if shown.DisableShield then shown:DisableShield() end
    end
end

-- Dives or surfaces, for a unit that can (`Can`'s Dive): `IssueDive`
-- toggles, so only where it isn't as asked already.
function Viewer.ViewerDive(data)
    if Alive(shown) and (shown:GetCurrentLayer() == 'Sub') ~= (data.On and true or false) then
        IssueDive({ shown })
    end
end

function Viewer.ViewerStun()
    if Alive(shown) then
        shown:SetStunned(5)
    end
end

function Start()
    local callbacks = import('/lua/SimCallbacks.lua')
    local game = callbacks.DoCallback
    callbacks.DoCallback = function(name, data, units)
        local fn = Viewer[name]
        if fn then
            LOG('model viewer: ' .. name)
            fn(data or {}, units)
        else
            game(name, data, units)
        end
    end
    -- The target's army is the unit's enemy; neither shoots on its own.
    SetAlliance(1, 2, 'Enemy')
    FindPlaces()
    -- Energy and mass to spare: a shield needs power to stay up, a weapon
    -- to charge.
    local brain = ArmyBrains[1]
    Stock(brain)
    LOG('model viewer: ready')
end
