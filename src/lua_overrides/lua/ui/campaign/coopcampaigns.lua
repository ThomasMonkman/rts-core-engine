-- FAF's co-op campaigns, where the main menu's Campaign button leads when the
-- game runs with FAF's co-op mod (`--game-type faf-coop-campaigns`): every
-- campaign FAF has and its missions, whether they're on this computer or not.
-- A missing one is downloaded from FAF's map vault (`net::coop_missions`).
-- Playing one opens FAF's own lobby with the mission as its map, alone or
-- hosting: difficulty, factions and the launch are FAF's, as from its client.
--
-- What's listed is data: coopmissions.lua, or the co-op mod's own list
-- (docs/guides/coop-campaigns.md, docs/guides/coop-mission-list.md).

local UIUtil = import('/lua/ui/uiutil.lua')
local LayoutHelpers = import('/lua/maui/layouthelpers.lua')
local MapUtil = import('/lua/ui/maputil.lua')
local Prefs = import('/lua/user/prefs.lua')
local Bitmap = import('/lua/maui/bitmap.lua').Bitmap
local Group = import('/lua/maui/group.lua').Group
local ItemList = import('/lua/maui/itemlist.lua').ItemList
local MapPreview = import('/lua/ui/controls/mappreview.lua').MapPreview
local WrapText = import('/lua/maui/text.lua').WrapText

-- The lists of missions, the first that can be read is used.
local Lists = { '/mods/coop/campaigns.lua', '/lua/ui/campaign/coopmissions.lua' }

-- The mission last looked at (its folder), in the profile.
local LastMission = 'LastCoopMission'

local LineColor = 'ff7d9d9d'
local DimColor = 'ffaaaaaa'
local TagColors = {
    UEF = 'ff00d7ff',
    CYBRAN = 'ffff5a5a',
    AEON = 'ffb5ff39',
    SERAPHIM = 'ffffd23f',
    OFFICIAL = DimColor,
    CUSTOM = DimColor,
}

-------------------------------------------------------------------------------
-- The missions

--- Whether the game runs with FAF's co-op mod: its lobby then takes co-op
--- missions, and says so here (the mod's hook of uiutil.lua).
---@return boolean
function IsCoop()
    return UIUtil.requiredType == 'campaign_coop'
end

--- A mission's map folder without the version, in lower case: `scca_coop_e01`
--- for `SCCA_Coop_E01.v0024`, and the version (24; nil without one).
local function SplitFolder(folder)
    folder = string.lower(folder)
    local _, _, name, version = string.find(folder, '^(.+)%.v(%d+)$')
    if name then
        return name, tonumber(version)
    end
    return folder
end

--- Whether one copy of a mission is used rather than another: a folder
--- without a version is a mission maker's own copy, and goes first.
local function IsNewer(version, other)
    return version == nil or (other ~= nil and version > other)
end

--- The scenario file of every map folder there is, by its name without the
--- version: `{ file, version }`, the newest version of each.
local function InstalledMaps()
    local installed = {}
    for _, file in DiskFindFiles('/maps', '*_scenario.lua') do
        local _, _, folder = string.find(file, '^/[Mm][Aa][Pp][Ss]/([^/]+)/[^/]+$')
        if folder then
            local name, version = SplitFolder(folder)
            if not installed[name] or IsNewer(version, installed[name].version) then
                installed[name] = { file = file, version = version }
            end
        end
    end
    return installed
end

--- What is wrong with a list of campaigns; nil when nothing is.
local function Problem(campaigns)
    if type(campaigns) ~= 'table' or table.empty(campaigns) then
        return 'it has no Campaigns'
    end
    for i, campaign in campaigns do
        if type(campaign) ~= 'table' or type(campaign.name) ~= 'string' or type(campaign.missions) ~= 'table' then
            return 'campaign ' .. tostring(i) .. ' needs a name and missions'
        end
        for j, mission in campaign.missions do
            if type(mission) ~= 'table' or type(mission.folder) ~= 'string' or type(mission.name) ~= 'string' or type(mission.version) ~= 'number' then
                return 'mission ' .. tostring(j) .. ' of ' .. campaign.name .. ' needs a folder, a name and a version'
            end
        end
    end
end

--- The campaigns as the list has them: the co-op mod's own list, or the
--- engine's when it has none or there's a mistake in it (which is logged).
local function ReadList()
    for _, path in Lists do
        if DiskGetFileInfo(path) then
            local data = {}
            local ok, err = pcall(doscript, path, data)
            local problem = (not ok and tostring(err)) or Problem(data.Campaigns)
            if not problem then
                return data.Campaigns
            end
            WARN('co-op campaigns: ' .. path .. ' is left out: ' .. problem)
        end
    end
    return {}
end

--- The scenario of an installed map; nil for one that can't be read.
local function ReadScenario(file)
    local ok, scenario = pcall(MapUtil.LoadScenarioInfoFile, file)
    if ok and type(scenario) == 'table' then
        return scenario
    end
    WARN('co-op campaigns: ' .. file .. " can't be read" .. (ok and '' or (': ' .. tostring(scenario))))
end

---@class CoopMission
---@field name string
---@field folder string         # its map folder, without a version
---@field version? number       # a version the vault has; nil when it isn't listed
---@field number? number        # its place in its campaign
---@field file? FileName        # its scenario file, when it is installed
---@field installed? number     # the version installed (nil for a copy without one)

---@class CoopCampaign
---@field name string
---@field tag string
---@field missions CoopMission[]

--- Every campaign and its missions, with what is installed. Installed co-op
--- missions the list doesn't name go to the campaign for them.
---@return CoopCampaign[]
function GetCampaigns()
    local installed = InstalledMaps()
    local campaigns, others = {}, nil
    for _, listed in ReadList() do
        local campaign = { name = listed.name, tag = listed.tag or 'CUSTOM', missions = {} }
        table.insert(campaigns, campaign)
        if listed.others then
            others = campaign
        end
        for i, mission in listed.missions do
            local key = string.lower(mission.folder)
            local copy = installed[key]
            table.insert(campaign.missions, {
                name = mission.name,
                folder = mission.folder,
                version = mission.version,
                number = listed.numbered and i or nil,
                file = copy and copy.file,
                installed = copy and copy.version,
            })
            installed[key] = nil
        end
    end

    local unlisted = {}
    for name, copy in installed do
        local scenario = ReadScenario(copy.file)
        if scenario and scenario.type == 'campaign_coop' then
            table.insert(unlisted, { name = LOC(scenario.name or name), folder = name, file = copy.file, installed = copy.version })
        end
    end
    if unlisted[1] then
        table.sort(unlisted, function(a, b) return a.folder < b.folder end)
        if not others then
            others = { name = 'Other missions', tag = 'CUSTOM', missions = {} }
            table.insert(campaigns, others)
        end
        for _, mission in unlisted do
            table.insert(others.missions, mission)
        end
    end

    -- One without missions has nothing to show.
    local shown = {}
    for _, campaign in campaigns do
        if campaign.missions[1] then
            table.insert(shown, campaign)
        end
    end
    return shown
end

--- The scenario file a co-op lobby starts with: `wanted` if it is there, else
--- the first installed mission; nil when no mission is installed.
---@param wanted? FileName
---@return FileName?
function LobbyScenario(wanted)
    -- Not DiskGetFileInfo: FAF's keeps the answer, so a mission asked for
    -- before it is downloaded would be missing until the next start.
    for _, file in wanted and DiskFindFiles('/maps', '*_scenario.lua') or {} do
        if string.lower(file) == string.lower(wanted) then
            return wanted
        end
    end
    for _, campaign in GetCampaigns() do
        for _, mission in campaign.missions do
            if mission.file then
                return mission.file
            end
        end
    end
end

-------------------------------------------------------------------------------
-- The screen

local GUI = false

--- A list's row: a framed box that lights up under the mouse and when it is
--- the one chosen, as FA's operation list draws them.
local function CreateRow(list, height, onClick)
    local row = Group(list)
    LayoutHelpers.SetHeight(row, height)
    row.Width:Set(list.Width)

    row.fill = Bitmap(row)
    row.fill:SetSolidColor(LineColor)
    LayoutHelpers.FillParent(row.fill, row)
    row.fill:SetAlpha(0)
    row.fill:DisableHitTest()

    local function Line(side)
        local line = Bitmap(row)
        line:SetSolidColor(LineColor)
        line:DisableHitTest()
        LayoutHelpers.FillParent(line, row)
        line[side.from]:Set(function() return row[side.at]() + side.offset end)
    end
    Line({ from = 'Bottom', at = 'Top', offset = 1 })
    Line({ from = 'Top', at = 'Bottom', offset = -1 })
    Line({ from = 'Right', at = 'Left', offset = 1 })
    Line({ from = 'Left', at = 'Right', offset = -1 })

    row.SetChosen = function(self, chosen)
        self.chosen = chosen
        self.fill:SetAlpha(chosen and 0.6 or 0)
    end
    row.HandleEvent = function(self, event)
        if event.Type == 'MouseEnter' then
            if not self.chosen then
                self.fill:SetAlpha(0.3)
                PlaySound(Sound({ Cue = 'UI_Tab_Rollover_01', Bank = 'Interface' }))
            end
        elseif event.Type == 'MouseExit' then
            if not self.chosen then
                self.fill:SetAlpha(0)
            end
        elseif event.Type == 'ButtonPress' then
            if not self.chosen then
                PlaySound(Sound({ Cue = 'UI_Tab_Click_01', Bank = 'Interface' }))
                onClick()
            end
        else
            return false
        end
        return true
    end
    return row
end

--- A list of rows in a `width` by `height` box, `gap` apart. When they don't
--- all fit it scrolls, by the wheel or its scrollbar. `Fill` replaces its
--- rows, all of one height.
local function CreateList(parent, width, height, gap)
    local list = Group(parent)
    LayoutHelpers.SetDimensions(list, width, height)
    list.rows, list.top, list.visible = {}, 1, 1

    list.Fill = function(self, rows, rowHeight)
        for _, row in self.rows do
            row:Destroy()
        end
        self.rows = rows
        self.rowStep = rowHeight + gap
        self.visible = math.floor((height + gap) / self.rowStep)
        self:ScrollSetTop('Vert', 1)
        if self:IsScrollable('Vert') then
            self.scroll:Show()
        else
            self.scroll:Hide()
        end
    end
    list.GetScrollValues = function(self, axis)
        local count = table.getn(self.rows)
        return 1, count + 1, self.top, math.min(self.top + self.visible, count + 1)
    end
    list.IsScrollable = function(self, axis)
        return table.getn(self.rows) > self.visible
    end
    list.ScrollLines = function(self, axis, delta)
        self:ScrollSetTop(axis, self.top + math.floor(delta))
    end
    list.ScrollPages = function(self, axis, delta)
        self:ScrollSetTop(axis, self.top + math.floor(delta) * self.visible)
    end
    list.ScrollSetTop = function(self, axis, top)
        self.top = math.max(1, math.min(math.floor(top), table.getn(self.rows) - self.visible + 1))
        for i, row in self.rows do
            if i >= self.top and i < self.top + self.visible then
                LayoutHelpers.AtLeftTopIn(row, self, 0, (i - self.top) * self.rowStep)
                row:Show()
            else
                row:Hide()
            end
        end
    end
    list.HandleEvent = function(self, event)
        if event.Type == 'WheelRotation' and self:IsScrollable('Vert') then
            self:ScrollLines('Vert', event.WheelRotation > 0 and -1 or 1)
            return true
        end
        return false
    end
    -- Over the ends of the rows, inside the panel's frame.
    list.scroll = UIUtil.CreateVertScrollbarFor(list, -20)
    list.scroll:Hide()
    return list
end

--- A text that never takes the mouse from the row it is on.
local function CreateLabel(parent, text, size, color)
    local label = UIUtil.CreateText(parent, text, size, UIUtil.bodyFont)
    label:DisableHitTest()
    if color then
        label:SetColor(color)
    end
    return label
end

local CampaignRowHeight = 30
local MissionRowHeight = 26

local function CreateCampaignRow(list, campaign, onClick)
    local row = CreateRow(list, CampaignRowHeight, onClick)
    local icon = '/faction_icon-sm/' .. string.lower(campaign.tag) .. '_ico.dds'
    if DiskGetFileInfo('/textures/ui/common' .. icon) then
        local bitmap = Bitmap(row, UIUtil.UIFile(icon))
        bitmap:DisableHitTest()
        LayoutHelpers.AtLeftIn(bitmap, row, 8)
        LayoutHelpers.AtVerticalCenterIn(bitmap, row)
    end
    local name = CreateLabel(row, LOC(campaign.name), 16)
    LayoutHelpers.AtLeftIn(name, row, 40)
    LayoutHelpers.AtVerticalCenterIn(name, row)
    local tag = CreateLabel(row, campaign.tag, 12, TagColors[campaign.tag] or DimColor)
    LayoutHelpers.AtRightIn(tag, row, 12)
    LayoutHelpers.AtVerticalCenterIn(tag, row)
    return row
end

local function CreateMissionRow(list, mission, onClick)
    local row = CreateRow(list, MissionRowHeight, onClick)
    local text = LOC(mission.name)
    if mission.number then
        text = mission.number .. '.  ' .. text
    end
    local name = CreateLabel(row, text, 15)
    LayoutHelpers.AtLeftIn(name, row, 12)
    LayoutHelpers.AtVerticalCenterIn(name, row)
    row.state = CreateLabel(row, '', 12, DimColor)
    LayoutHelpers.AtRightIn(row.state, row, 12)
    LayoutHelpers.AtVerticalCenterIn(row.state, row)
    return row
end

--- How far a download is, "35%", or how much has come if the vault didn't
--- say how big it is.
local function DownloadProgress(download)
    local received = download.received or 0
    if download.total and download.total > 0 then
        return string.format('%d%%', math.floor(100 * received / download.total))
    end
    return string.format('%.1f MB', received / 1048576)
end

--- What a mission's row says at its end.
local function MissionState(mission, download)
    if mission.file then
        return mission.installed and ('v' .. mission.installed) or 'your copy'
    elseif not download then
        return 'not downloaded'
    elseif download.state == 'downloading' then
        return DownloadProgress(download)
    end
    return 'failed'
end

--- How many can play a mission: "1-4 players".
local function PlayersText(scenario)
    local teams = scenario.Configurations and scenario.Configurations.standard and scenario.Configurations.standard.teams
    local players = 0
    for _, army in teams and teams[1] and teams[1].armies or {} do
        if StringStartsWith(army, 'Player') then
            players = players + 1
        end
    end
    if players > 1 then
        return '1-' .. players .. ' players'
    end
    return players == 1 and '1 player' or nil
end

--- Shows `text` in the description, wrapped, beside the map's preview or, for
--- a mission without one, in its place too.
local function SetDescription(text, withPreview)
    local area = GUI.description
    LayoutHelpers.AtLeftIn(area, GUI.details, withPreview and 172 or 0)
    area:DeleteAllItems()
    -- Some scenario files spell their line breaks out.
    text = string.gsub(text, '\\n', '\n')
    for _, line in WrapText(text, area.Width(), function(part) return area:GetStringAdvance(part) end) do
        area:AddItem(line)
    end
    area:ScrollToTop()
    if area:NeedsScrollBar() then
        area.scroll:Show()
    else
        area.scroll:Hide()
    end
end

--- Turns a button on or off when it isn't already. While it is off it doesn't
--- hear the mouse come or go, which FAF's Button goes by to light up and to
--- take a click, so that is looked up when it's turned on again.
local function SetEnabled(button, enabled)
    if button.enabled == enabled then
        return
    end
    button.enabled = enabled
    if enabled then
        local mouse = GetMouseScreenPos()
        button.mMouseOver = mouse[1] >= button.Left() and mouse[1] <= button.Right() and mouse[2] >= button.Top() and mouse[2] <= button.Bottom()
        button:Enable()
    else
        button:Disable()
    end
end

--- Brings the rows' ends, the details and the buttons up to date with the
--- chosen mission and the downloads.
local function Refresh()
    local chosen = GUI.mission
    for i, mission in GUI.campaign.missions do
        local state = MissionState(mission, not mission.file and __coop_mission_status(mission.folder))
        local label = GUI.missions.rows[i].state
        label:SetText(state)
        label:SetColor(state == 'failed' and TagColors.CYBRAN or DimColor)
    end

    local download = __coop_mission_status(chosen.folder)
    local downloading = download and download.state == 'downloading'
    local button, other, update = GUI.playBtn, GUI.hostBtn, GUI.updateBtn
    if chosen.file then
        button.label:SetText('Play')
        button.OnClick = function() Play(chosen) end
        SetEnabled(button, true)
        SetEnabled(other, true)
    else
        SetEnabled(other, false)
        if downloading then
            button.label:SetText('Downloading ' .. DownloadProgress(download))
            SetEnabled(button, false)
        else
            button.label:SetText(download and download.state == 'failed' and 'Try Again' or 'Download')
            button.OnClick = function() Download(chosen) end
            SetEnabled(button, true)
        end
    end
    if download and download.state == 'failed' then
        GUI.problem:SetText("It couldn't be downloaded: " .. tostring(download.reason))
    end
    -- An older copy than the list knows of.
    if chosen.installed and chosen.version and chosen.installed < chosen.version then
        update:Show()
        update.label:SetText(downloading and DownloadProgress(download) or 'Update')
        SetEnabled(update, not downloading)
    else
        update:Hide()
    end
end

local function ShowMission(mission)
    GUI.mission = mission
    GUI.problem:SetText('')
    for i, row in GUI.missions.rows do
        row:SetChosen(GUI.campaign.missions[i] == mission)
    end
    Prefs.SetToCurrentProfile(LastMission, mission.folder)

    GUI.title:SetText(LOC(mission.name))
    local scenario = mission.file and ReadScenario(mission.file)
    if scenario then
        local facts = { mission.installed and ('Version ' .. mission.installed) or 'Your own copy' }
        table.insert(facts, PlayersText(scenario))
        GUI.facts:SetText(table.concat(facts, ', '))
        local preview = GUI.preview:SetTextureFromMap(scenario.map)
        if preview then GUI.preview:Show() else GUI.preview:Hide() end
        SetDescription(LOC(scenario.description or ''), preview)
    else
        GUI.preview:Hide()
        GUI.facts:SetText('Not on this computer yet')
        SetDescription("Download gets the newest version from FAF's map vault. It goes where the FAF client keeps its maps, so both can use it.")
    end
    Refresh()
end

local function ShowCampaign(campaign, mission)
    GUI.campaign = campaign
    for i, row in GUI.list.rows do
        row:SetChosen(GUI.campaigns[i] == campaign)
    end
    local rows = {}
    for i, each in campaign.missions do
        local listed = each
        rows[i] = CreateMissionRow(GUI.missions, listed, function() ShowMission(listed) end)
    end
    GUI.missions:Fill(rows, MissionRowHeight)
    ShowMission(mission or campaign.missions[1])
end

--- Reads what's installed again and shows the same mission.
local function Reload()
    GUI.campaigns = GetCampaigns()
    local campaign, mission = FindMission(GUI.campaigns, GUI.mission.folder)
    local top = GUI.missions.top
    ShowCampaign(campaign or GUI.campaigns[1], mission)
    GUI.missions:ScrollSetTop('Vert', top)
end

--- A mission of `campaigns` by its folder, and its campaign.
function FindMission(campaigns, folder)
    for _, campaign in campaigns do
        for _, mission in campaign.missions do
            if folder and string.lower(mission.folder) == string.lower(folder) then
                return campaign, mission
            end
        end
    end
end

--- Starts a mission's download; the screen's thread follows it.
function Download(mission)
    GUI.problem:SetText('')
    if not __coop_mission_download(mission.folder, mission.version) then
        GUI.problem:SetText("There's no folder to download maps to.")
    end
    Refresh()
end

--- Follows the downloads while the screen is up: the numbers on it, and the
--- mission itself once one is done.
local function FollowDownloads()
    local finished = {}
    -- Those done before the screen opened are in its list already.
    for _, campaign in GUI.campaigns do
        for _, mission in campaign.missions do
            local download = __coop_mission_status(mission.folder)
            finished[mission.folder] = download and download.state == 'done'
        end
    end
    while true do
        WaitSeconds(0.2)
        local anyDone, anyDownload = false, false
        for _, campaign in GUI.campaigns do
            for _, mission in campaign.missions do
                local download = __coop_mission_status(mission.folder)
                if download and download.state == 'done' and not finished[mission.folder] then
                    finished[mission.folder] = true
                    anyDone = true
                elseif download then
                    anyDownload = true
                end
            end
        end
        if anyDone then
            Reload()
        elseif anyDownload then
            Refresh()
        end
    end
end

local function StopFollowing()
    if GUI.thread then
        KillThread(GUI.thread)
        GUI.thread = nil
    end
end

--- Leaves the screen's background up for FAF's lobby screens, and comes back
--- when they're left.
local function LeaveForLobby(open)
    StopFollowing()
    GUI.content:Destroy()
    local parent = GUI.parent
    open(parent, function()
        parent:Destroy()
        CreateUI()
    end)
end

--- Opens FAF's skirmish lobby with the mission as its map.
function Play(mission)
    local playerName = Prefs.GetCurrentProfile().Name or 'Unknown'
    LeaveForLobby(function(parent, back)
        local lobby = import('/lua/ui/lobby/lobby.lua')
        lobby.CreateLobby('None', 0, playerName, nil, nil, parent, back)
        lobby.HostGame(LOC(mission.name), mission.file, true)
    end)
end

--- Opens FAF's "create a game" screen, which hosts the last map played and
--- offers the last game's name.
function Host(mission)
    Prefs.SetToCurrentProfile('LastScenario', mission.file)
    Prefs.SetToCurrentProfile('last_game_name', LOC(mission.name))
    LeaveForLobby(function(parent, back)
        import('/lua/ui/lobby/gamecreate.lua').CreateUI(nil, parent, back)
    end)
end

function CreateUI()
    local SelectCampaign = import('/lua/ui/campaign/selectcampaign.lua')
    local campaigns = GetCampaigns()
    local parent = Group(GetFrame(0))
    LayoutHelpers.FillParent(parent, GetFrame(0))
    parent:DisableHitTest()
    local ambient = PlaySound(Sound({ Cue = 'AMB_SER_OP_Briefing', Bank = 'AmbientTest' }))
    parent.OnDestroy = function(self)
        StopSound(ambient)
    end
    local backgrounds = SelectCampaign.CreateBackground(parent)
    local content = Group(parent)
    LayoutHelpers.FillParent(content, parent)
    content:DisableHitTest()
    GUI = { parent = parent, content = content, campaigns = campaigns }

    local heading = UIUtil.CreateText(content, 'Co-op Campaigns', 24)
    LayoutHelpers.AtHorizontalCenterIn(heading, backgrounds.top)
    LayoutHelpers.AtTopIn(heading, backgrounds.top, 10)

    local function Button(style, label, size, onClick)
        local button = UIUtil.CreateButtonStd(content, style, label, size, 2)
        button.OnClick = onClick
        return button
    end
    local backBtn = Button('/scx_menu/small-btn/small', '<LOC sel_campaign_0012>Back', 16, function()
        StopFollowing()
        parent:Destroy()
        import('/lua/ui/menus/main.lua').CreateUI()
    end)
    LayoutHelpers.AtLeftIn(backBtn, backgrounds.bottom, 25)
    LayoutHelpers.AtBottomIn(backBtn, backgrounds.bottom, -4)
    import('/lua/ui/uimain.lua').SetEscapeHandler(function() backBtn.OnClick() end)
    if not campaigns[1] then
        return
    end
    GUI.hostBtn = Button('/scx_menu/small-btn/small', 'Host Game', 16, function() Host(GUI.mission) end)
    LayoutHelpers.AtLeftIn(GUI.hostBtn, backgrounds.bottom, 232)
    LayoutHelpers.AtBottomIn(GUI.hostBtn, backgrounds.bottom, -4)
    GUI.updateBtn = Button('/scx_menu/small-btn/small', 'Update', 16, function() Download(GUI.mission) end)
    LayoutHelpers.AtLeftIn(GUI.updateBtn, backgrounds.bottom, 439)
    LayoutHelpers.AtBottomIn(GUI.updateBtn, backgrounds.bottom, -4)
    GUI.playBtn = Button('/scx_menu/medium-no-br-btn/medium-uef', 'Play', 20)
    LayoutHelpers.AtRightIn(GUI.playBtn, backgrounds.bottom, 20)
    LayoutHelpers.AtBottomIn(GUI.playBtn, backgrounds.bottom, 2)

    -- The campaigns, on the left, under the panel's title bar.
    local left = Bitmap(content, UIUtil.UIFile('/scx_menu/campaign-select/panel_bmp.dds'))
    LayoutHelpers.AtHorizontalCenterIn(left, content, -230)
    LayoutHelpers.AtVerticalCenterIn(left, content, -10)
    left:DisableHitTest()
    SelectCampaign.Brackets(left)
    local title = UIUtil.CreateText(left, 'Campaigns', 20)
    LayoutHelpers.AtHorizontalCenterIn(title, left)
    LayoutHelpers.AtTopIn(title, left, 22)
    GUI.list = CreateList(left, 372, 234, 4)
    LayoutHelpers.AtLeftTopIn(GUI.list, left, 28, 68)
    local rows = {}
    for i, each in campaigns do
        local index = i
        rows[i] = CreateCampaignRow(GUI.list, each, function() ShowCampaign(GUI.campaigns[index]) end)
    end
    GUI.list:Fill(rows, CampaignRowHeight)

    -- The campaign's missions, and what the chosen one is, on the right.
    local right = Bitmap(content, UIUtil.UIFile('/scx_menu/campaign-select/panel-list_bmp.dds'))
    LayoutHelpers.AtHorizontalCenterIn(right, content, 230)
    LayoutHelpers.AtVerticalCenterIn(right, content, -10)
    right:DisableHitTest()
    SelectCampaign.Brackets(right)
    GUI.missions = CreateList(right, 372, 243, 5)
    LayoutHelpers.AtLeftTopIn(GUI.missions, right, 26, 28)
    local rule = Bitmap(right)
    rule:SetSolidColor(LineColor)
    rule:DisableHitTest()
    LayoutHelpers.AtLeftTopIn(rule, right, 26, 284)
    LayoutHelpers.SetDimensions(rule, 372, 1)

    local details = Group(right)
    LayoutHelpers.AtLeftTopIn(details, right, 28, 294)
    LayoutHelpers.SetDimensions(details, 368, 240)
    details:DisableHitTest()
    GUI.details = details
    GUI.title = UIUtil.CreateText(details, '', 20)
    LayoutHelpers.AtLeftTopIn(GUI.title, details)
    GUI.facts = CreateLabel(details, '', 14, DimColor)
    LayoutHelpers.Below(GUI.facts, GUI.title, 2)
    GUI.preview = MapPreview(details)
    LayoutHelpers.AtLeftTopIn(GUI.preview, details, 0, 52)
    LayoutHelpers.SetDimensions(GUI.preview, 160, 160)
    GUI.preview:DisableHitTest()
    GUI.description = ItemList(details)
    GUI.description:SetFont(UIUtil.bodyFont, 14)
    GUI.description:SetColors(UIUtil.fontColor, '00000000', UIUtil.fontColor, '00000000')
    GUI.description:ShowMouseoverItem(false)
    LayoutHelpers.AtLeftTopIn(GUI.description, details, 0, 50)
    LayoutHelpers.AtRightIn(GUI.description, details, 22)
    LayoutHelpers.SetHeight(GUI.description, 164)
    GUI.description.scroll = UIUtil.CreateVertScrollbarFor(GUI.description)
    GUI.problem = CreateLabel(details, '', 13, TagColors.CYBRAN)
    LayoutHelpers.AtLeftTopIn(GUI.problem, details, 0, 220)

    local campaign, mission = FindMission(campaigns, Prefs.GetFromCurrentProfile(LastMission))
    ShowCampaign(campaign or campaigns[1], mission)
    GUI.thread = ForkThread(FollowDownloads)
end
