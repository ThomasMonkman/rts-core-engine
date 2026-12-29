-- The updater's dialogs (engine), over the main menu: a newer version is
-- out (or needed to play online), its download and install, what went
-- wrong, and going back to the version before.
--
-- `Start` (from `front_end.lua`) looks for a newer version once the menu is
-- up, unless the option `update_check` is off. `Open` is the Extras menu's
-- Updates. `OnlineBlocked` is asked before the multiplayer screen opens.
--
-- The work is the engine's (`src/update`), on threads of its own: these
-- dialogs start it and read how it's going (`__update_status`) each frame.
-- docs/guides/updating.md has the whole flow.
--
-- Built from the game's own pieces: the profile manager's panel, brackets
-- and buttons, and the campaign briefing's progress bar.

local UIUtil = import("/lua/ui/uiutil.lua")
local LayoutHelpers = import("/lua/maui/layouthelpers.lua")
local Group = import("/lua/maui/group.lua").Group
local Bitmap = import("/lua/maui/bitmap.lua").Bitmap
local ItemList = import("/lua/maui/itemlist.lua").ItemList
local StatusBar = import("/lua/maui/statusbar.lua").StatusBar
local WrapText = import("/lua/maui/text.lua").WrapText
local Prefs = import("/lua/user/prefs.lua")

--- The main menu's yellow for what matters, and the rest.
local COLORS = { heading = 'fffeff77', dim = 'ff6a7c80', alert = 'ffff5a3c', cover = '78000000' }

--- Seconds the finished update shows before the restart.
local RESTART_AFTER = 4

--- What an update does, in order, by the engine's names for the steps
--- (`restart` is ours). `%s` is the new version, or the old one in `old`.
local STEPS = {
    { key = 'download', text = "<LOC update_0001>Download version %s" },
    { key = 'verify', text = "<LOC update_0002>Check the download" },
    { key = 'unpack', text = "<LOC update_0003>Unpack it" },
    { key = 'test', text = "<LOC update_0004>Test it on this computer" },
    { key = 'backup', text = "<LOC update_0005>Keep version %s as a restore point", old = true },
    { key = 'install', text = "<LOC update_0006>Install" },
    { key = 'restart', text = "<LOC update_0007>Restart" },
}

--- The line over the progress bar at each step.
local DOING = {
    verify = "<LOC update_0008>Checking the download...",
    unpack = "<LOC update_0009>Unpacking...",
    test = "<LOC update_0010>Testing the new version...",
    backup = "<LOC update_0011>Making a restore point...",
    install = "<LOC update_0012>Installing...",
}

--- What went wrong, by the step it did.
local FAILED = {
    check = "<LOC update_0013>Couldn't look for updates",
    download = "<LOC update_0014>The download failed",
    verify = "<LOC update_0015>The download is not the released file",
    unpack = "<LOC update_0016>The download couldn't be unpacked",
    test = "<LOC update_0017>The new version doesn't run on this computer",
    backup = "<LOC update_0018>The restore point couldn't be made",
    install = "<LOC update_0019>The new version couldn't be installed",
    undo = "<LOC update_0066>The update stopped halfway",
    rollback = "<LOC update_0020>Going back failed",
}

--- The dialog showing (one at a time).
local dialog = false

--- Whether the main menu itself shows, not a screen opened from it.
local menuShown = true

--- Closes the dialog and gives the menu back.
local function Close()
    if dialog then
        local closed = dialog
        dialog = false
        closed:Destroy()
        if closed.onClose then
            closed.onClose()
        end
    end
end

--- An empty dialog in place of the one showing: `title`, `body` (the
--- panel's window), `strip` (the band under it) and `buttons`, at most
--- three: `{ label, action }`. Enter presses the one numbered `enter` (or
--- the first), Escape `escape` (or the last). An `onClose` lasts until the
--- player closes the last of the dialogs.
local function CreateDialog(title, buttons, onClose)
    onClose = onClose or (dialog and dialog.onClose)
    if dialog then
        dialog:Destroy()
    end

    local frame = GetFrame(0)
    local parent = Group(frame, "updater")
    LayoutHelpers.FillParent(parent, frame)
    parent.Depth:Set(frame:GetTopmostDepth() + 10)
    parent.onClose = onClose

    local cover = Bitmap(parent)
    LayoutHelpers.FillParent(cover, parent)
    cover:SetSolidColor(COLORS.cover)

    local panel = Bitmap(parent, UIUtil.UIFile('/scx_menu/profile/panel_bmp.dds'))
    LayoutHelpers.AtCenterIn(panel, parent)
    LayoutHelpers.DepthOverParent(panel, cover, 10)
    parent.brackets = UIUtil.CreateDialogBrackets(panel, 43, 32, 43, 30)

    local titleText = UIUtil.CreateText(panel, title, 20)
    LayoutHelpers.AtTopIn(titleText, panel, 24)
    LayoutHelpers.AtHorizontalCenterIn(titleText, panel)

    parent.body = Group(panel, "updaterBody")
    LayoutHelpers.AtLeftTopIn(parent.body, panel, 40, 80)
    LayoutHelpers.SetDimensions(parent.body, 500, 220)
    parent.strip = Group(panel, "updaterStrip")
    LayoutHelpers.AtLeftTopIn(parent.strip, panel, 40, 308)
    LayoutHelpers.SetDimensions(parent.strip, 500, 54)

    parent.buttons = {}
    local count = table.getn(buttons)
    for index = 1, count do
        local button = buttons[index]
        local action = button[2]
        local control = UIUtil.CreateButtonStd(panel, '/scx_menu/small-btn/small', button[1], 14, 2)
        control.OnClick = function(self)
            action()
        end
        LayoutHelpers.AtTopIn(control, panel, 365)
        -- Side by side about the middle, their clear edges overlapping as
        -- the profile manager's.
        local place = index - (count + 1) / 2
        control.Left:Set(function()
            return math.floor(panel.Left() + (panel.Width() - control.Width()) / 2 + place * (control.Width() - LayoutHelpers.ScaleNumber(15)))
        end)
        parent.buttons[index] = control
    end
    local function Press(index)
        return function()
            local button = parent.buttons[index]
            if button and not button:IsDisabled() then
                button:OnClick()
            end
        end
    end
    UIUtil.MakeInputModal(parent, Press(buttons.enter or 1), Press(buttons.escape or count))

    dialog = parent
    return parent
end

--- Lines of text from the top of `parent`, wrapped to its width: each
--- `{ text, size, color, gap (above it) }`. Returns the last control and
--- how much height they take.
local function CreateLines(parent, lines)
    local last, height = false, 0
    for _, line in lines do
        local size = line[2] or 14
        local gap = line[4] or 0
        local measure = UIUtil.CreateText(parent, '', size, UIUtil.bodyFont)
        local wrapped = WrapText(LOC(line[1]), parent.Width(), function(text) return measure:GetStringAdvance(text) end)
        measure:Destroy()
        for _, words in wrapped do
            local text = UIUtil.CreateText(parent, words, size, UIUtil.bodyFont)
            text:SetColor(line[3] or UIUtil.fontColor)
            text:DisableHitTest()
            if last then
                LayoutHelpers.Below(text, last, gap)
            else
                LayoutHelpers.AtLeftTopIn(text, parent, 0, gap)
            end
            height = height + text.Height() + LayoutHelpers.ScaleNumber(gap)
            last, gap = text, 1
        end
    end
    return last, height
end

--- One line in the middle of the band.
local function StripText(parent, text)
    local line = UIUtil.CreateText(parent.strip, text, 13, UIUtil.bodyFont)
    line:DisableHitTest()
    LayoutHelpers.AtCenterIn(line, parent.strip)
    return line
end

--- `text` with its `%s` filled in, translated first.
local function Fill(text, ...)
    return string.format(LOC(text), unpack(arg))
end

--- `bytes` as "81.1 MB".
local function Megabytes(bytes)
    return string.format("%.1f", bytes / 1000000)
end

local function CopyDetails(status)
    CopyToClipboard(string.format("RTS Core Engine %s, update to %s failed at %s:\n%s\nLog: %s",
        status.version, status.latest or "?", status.step or "?", status.reason or "?", status.log or "none"))
end

-------------------------------------------------------------------------------
-- The dialogs. Each replaces the one before.

local ShowProgress, ShowAvailable, ShowRollBack

--- An update or going back is in place: the program ends, and the engine
--- starts it again.
local function Restart()
    __update_restart()
    ExitApplication()
end

--- `status` failed: why, and that nothing is broken.
local function ShowFailed(status)
    local parent
    local copy = function()
        CopyDetails(status)
        parent.buttons[2].label:SetText(LOC("<LOC update_0021>Copied"))
    end
    local again = function()
        if status.step == 'check' then
            Open()
        elseif status.step == 'rollback' then
            ShowRollBack()
        else
            ShowProgress()
        end
    end
    parent = CreateDialog("<LOC update_0022>Update Failed", {
        { "<LOC update_0023>Try Again", again },
        { "<LOC update_0024>Copy Details", copy },
        { "<LOC _Close>Close", Close },
    })
    local lines = {
        { FAILED[status.step] or FAILED.install, 18, COLORS.alert },
        { string.upper(string.sub(status.reason, 1, 1)) .. string.sub(status.reason, 2), 13, nil, 10 },
    }
    if status.log then
        table.insert(lines, { Fill("<LOC update_0025>Every step is written down in %s", status.log), 12, COLORS.dim, 12 })
    end
    CreateLines(parent.body, lines)
    if status.step == 'undo' then
        StripText(parent, Fill("<LOC update_0067>Close the program and start it again: it puts version %s back.", status.version))
    elseif status.step ~= 'check' then
        StripText(parent, Fill("<LOC update_0026>Nothing has changed: version %s is still installed.", status.version))
    end
end

--- Downloads and installs, showing each step, then restarts.
ShowProgress = function()
    __update_install()
    local status = __update_status()
    local parent = CreateDialog(Fill("<LOC update_0027>Updating to %s", status.latest or ""), {
        { "<LOC _Cancel>Cancel", function() __update_cancel() end },
    })

    local rows = {}
    for index, step in STEPS do
        local row = UIUtil.CreateText(parent.body, Fill(step.text, step.old and status.version or status.latest), 15, UIUtil.bodyFont)
        LayoutHelpers.AtLeftTopIn(row, parent.body, 0, (index - 1) * 30 + 5)
        row.state = UIUtil.CreateText(parent.body, "", 15, UIUtil.bodyFont)
        LayoutHelpers.AtRightTopIn(row.state, parent.body, 0, (index - 1) * 30 + 5)
        rows[index] = row
    end
    -- The steps before `current` are done, those after it still to come.
    local function ShowSteps(current, progress)
        local done = true
        for index, step in STEPS do
            local row = rows[index]
            if step.key == current then
                done = false
                row:SetColor(COLORS.heading)
                row.state:SetColor(COLORS.heading)
                row.state:SetText(progress or "")
            elseif done then
                row:SetColor(UIUtil.fontColor)
                row.state:SetColor(UIUtil.fontColor)
                row.state:SetText(LOC("<LOC update_0028>Done"))
            else
                row:SetColor(COLORS.dim)
                row.state:SetText("")
            end
        end
    end

    local text = UIUtil.CreateText(parent.strip, "", 13, UIUtil.bodyFont)
    LayoutHelpers.AtLeftTopIn(text, parent.strip, 0, 6)
    local left = UIUtil.CreateText(parent.strip, "", 13, UIUtil.bodyFont)
    LayoutHelpers.AtRightTopIn(left, parent.strip, 0, 6)
    local bar = StatusBar(parent.strip, 0, 1, false, false,
        UIUtil.UIFile('/scx_menu/operation-briefing/status-bar-back_bmp.dds'),
        UIUtil.UIFile('/scx_menu/operation-briefing/status-bar_bmp.dds'), true)
    LayoutHelpers.AtLeftTopIn(bar, parent.strip, 0, 29)
    LayoutHelpers.SetDimensions(bar, 500, 14)
    parent.bar = bar

    -- The speed over the last few seconds, a look every half second.
    local speed, sinceLook, lastReceived = false, 0, 0
    local restartIn = RESTART_AFTER

    parent:SetNeedsFrameUpdate(true)
    parent.OnFrame = function(self, delta)
        status = __update_status()
        if status.state == 'failed' then
            ShowFailed(status)
        elseif status.state == 'available' then
            -- Cancelled.
            ShowAvailable(status, status.minimum)
        elseif status.state == 'installed' then
            restartIn = restartIn - delta
            ShowSteps('restart', "")
            bar:SetValue(1)
            left:SetText("")
            text:SetText(Fill("<LOC update_0029>Version %s is installed. Restarting in %d...", status.latest, math.max(1, math.ceil(restartIn))))
            if restartIn <= 0 then
                self:SetNeedsFrameUpdate(false)
                Restart()
            end
        elseif status.step == 'download' then
            local received, total = status.received or 0, status.total
            sinceLook = sinceLook + delta
            if sinceLook >= 0.5 then
                local now = (received - lastReceived) / sinceLook
                speed = speed and speed * 0.8 + now * 0.2 or now
                sinceLook, lastReceived = 0, received
            end
            local part = total > 0 and received / total or 0
            ShowSteps('download', string.format("%d%%", math.floor(part * 100)))
            bar:SetValue(part)
            text:SetText(Fill("<LOC update_0030>Downloading: %s of %s MB", Megabytes(received), Megabytes(total)))
            if speed and speed > 0 then
                left:SetText(Fill("<LOC update_0031>%s MB/s, %d s left", Megabytes(speed), math.ceil((total - received) / speed)))
            end
        else
            -- Seconds from here on: not to be cut short.
            parent.buttons[1]:Disable()
            ShowSteps(status.step, "")
            bar:SetValue(1)
            left:SetText("")
            text:SetText(LOC(DOING[status.step] or ""))
        end
    end
end

--- A newer version is out; `required` when online games need it.
ShowAvailable = function(status, required, onClose)
    local buttons = {}
    local installable = status.total > 0 and not status.cannot
    if installable then
        table.insert(buttons, { "<LOC update_0032>Update", ShowProgress })
    elseif status.page then
        table.insert(buttons, { "<LOC update_0033>Copy Link", function() CopyToClipboard(status.page) end })
    end
    if required then
        table.insert(buttons, { "<LOC update_0034>Play Offline", Close })
    else
        table.insert(buttons, { "<LOC update_0035>Not Now", Close })
        buttons.escape = table.getn(buttons)
        table.insert(buttons, { "<LOC update_0036>Skip Version", function()
            __update_skip()
            Close()
        end })
    end
    local parent = CreateDialog(required and "<LOC update_0037>Update Required" or "<LOC update_0038>Update Available", buttons, onClose)
    __update_asked()

    local lines
    if required then
        lines = {
            { Fill("<LOC update_0039>Online games need version %s or newer", status.minimum), 18, COLORS.alert },
            { Fill("<LOC update_0040>You have %s; %s is the newest.", status.version, status.latest), 14, nil, 6 },
        }
        if status.minimumReason and status.minimumReason ~= "" then
            table.insert(lines, { status.minimumReason, 14, nil, 6 })
        end
    else
        lines = {
            { Fill("<LOC update_0041>Version %s is out", status.latest), 18, COLORS.heading },
            { Fill("<LOC update_0042>You have %s. Everyone in a multiplayer game needs the same version.", status.version), 14, nil, 6 },
        }
    end
    if status.cannot then
        table.insert(lines, { Fill("<LOC update_0043>This copy can't update itself: %s.", status.cannot), 13, COLORS.dim, 8 })
    elseif status.total == 0 then
        table.insert(lines, { "<LOC update_0044>There's no download for this system yet: it usually follows within a day.", 13, COLORS.dim, 8 })
    end
    local last, height = CreateLines(parent.body, lines)

    if table.getn(status.notes) > 0 then
        local heading = UIUtil.CreateText(parent.body, Fill("<LOC update_0045>New in %s", status.latest), 14, UIUtil.titleFont)
        heading:SetColor(COLORS.heading)
        LayoutHelpers.Below(heading, last, 14)
        local list = ItemList(parent.body)
        LayoutHelpers.Below(list, heading, 5)
        LayoutHelpers.SetWidth(list, 478)
        list.Height:Set(function() return parent.body.Bottom() - list.Top() end)
        list:SetFont(UIUtil.bodyFont, 13)
        list:SetColors(UIUtil.fontColor, "00000000", UIUtil.fontColor, "00000000")
        for _, note in status.notes do
            local wrapped = WrapText(note, list.Width() - LayoutHelpers.ScaleNumber(16), function(text) return list:GetStringAdvance(text) end)
            for index, words in wrapped do
                list:AddItem((index == 1 and "- " or "   ") .. words)
            end
        end
        if list:NeedsScrollBar() then
            UIUtil.CreateVertScrollbarFor(list)
        end
    end

    if installable then
        StripText(parent, Fill("<LOC update_0046>A %s MB download. Version %s is kept, so you can go back to it.", Megabytes(status.total), status.version))
    elseif status.page then
        StripText(parent, status.page)
    end
end

--- Asks before going back to the version before, then restarts into it.
ShowRollBack = function(onClose)
    local saved = __update_saved()
    local version = __update_status().version
    if not saved.previous then
        Close()
        return
    end
    local parent = CreateDialog("<LOC update_0047>Roll Back", {
        { "<LOC update_0047>Roll Back", function()
            __update_rollback()
            local status = __update_status()
            if status.state == 'failed' then
                ShowFailed(status)
            else
                Restart()
            end
        end },
        { "<LOC _Cancel>Cancel", Close },
    }, onClose)
    CreateLines(parent.body, {
        { Fill("<LOC update_0048>Go back to version %s?", saved.previous), 18, COLORS.heading },
        { Fill("<LOC update_0049>The program restarts as it was before the update to %s. Your settings, replays and saved games stay as they are now.", version), 14, nil, 10 },
        { Fill("<LOC update_0050>You can only play online with others on %s. Games saved in %s may not load.", saved.previous, version), 14, nil, 10 },
        { Fill("<LOC update_0051>%s isn't offered by itself again; the version after it is.", version), 14, nil, 10 },
    })
end

--- What came of the last update, once, at the start after it.
local function ShowNotice(notice, onClose)
    local version = __update_status().version
    local previous = __update_saved().previous
    local title, lines, strip
    local buttons = { { "<LOC _Ok>OK", Close }, escape = 1 }
    if notice.kind == 'updated' then
        title = "<LOC update_0052>Update Complete"
        lines = {
            { Fill("<LOC update_0053>You're now on version %s", version), 18, COLORS.heading },
            { Fill("<LOC update_0054>Updated from %s. If something doesn't work as it should, you can go back at any time: Extras, then Updates.", notice.version), 14, nil, 10 },
        }
        if previous then
            table.insert(buttons, { "<LOC update_0047>Roll Back", ShowRollBack })
            strip = Fill("<LOC update_0055>Restore point: version %s", previous)
        end
    elseif notice.kind == 'rolledback' then
        title = "<LOC update_0056>Rolled Back"
        lines = {
            { Fill("<LOC update_0057>You're back on version %s", version), 18, COLORS.heading },
            { Fill("<LOC update_0051>%s isn't offered by itself again; the version after it is.", notice.version), 14, nil, 10 },
            { "<LOC update_0058>If it didn't work, please report it with update.log and the game logs (game*.log) from the program's folder.", 14, nil, 10 },
        }
    else
        title = "<LOC update_0059>Update Undone"
        lines = {
            { Fill("<LOC update_0060>The update to %s was cut short", notice.version), 18, COLORS.heading },
            { Fill("<LOC update_0061>Version %s has been put back whole. You can update again from Extras, then Updates.", version), 14, nil, 10 },
        }
    end
    local parent = CreateDialog(title, buttons, onClose)
    CreateLines(parent.body, lines)
    if strip then
        StripText(parent, strip)
    end
end

--- This is the newest version, or none could be looked for.
local function ShowCurrent(status, onClose)
    local buttons = { { "<LOC _Close>Close", Close } }
    local previous = __update_saved().previous
    if previous then
        table.insert(buttons, 1, { "<LOC update_0047>Roll Back", ShowRollBack })
        buttons.enter = 2
    end
    local parent = CreateDialog("<LOC update_0062>Updates", buttons, onClose)
    CreateLines(parent.body, {
        { Fill("<LOC update_0063>Version %s is the newest", status.version), 18, COLORS.heading },
        { "<LOC update_0064>New versions are looked for when the main menu opens. Options, Interface turns that off.", 14, nil, 10 },
    })
    if previous then
        StripText(parent, Fill("<LOC update_0055>Restore point: version %s", previous))
    end
end

--- Shows what the check found, for one the player asked for.
local function ShowResult(status, onClose)
    if status.state == 'failed' then
        ShowFailed(status)
    elseif status.state == 'available' then
        ShowAvailable(status, status.minimum, onClose)
    else
        ShowCurrent(status, onClose)
    end
end

-------------------------------------------------------------------------------
-- From outside.

--- The Extras menu's Updates: looks for a newer version now. `onClose`
--- brings the menu back.
function Open(onClose)
    __update_check(true)
    local parent = CreateDialog("<LOC update_0062>Updates", { { "<LOC _Cancel>Cancel", Close } }, onClose)
    CreateLines(parent.body, { { "<LOC update_0065>Looking for updates...", 18, COLORS.heading } })
    parent:SetNeedsFrameUpdate(true)
    parent.OnFrame = function(self, delta)
        local status = __update_status()
        if status.state ~= 'checking' then
            ShowResult(status)
        end
    end
end

--- Whether this version is too old to play online, by the newest release.
function OnlineBlocked()
    return __update_status().minimum ~= nil
end

--- Says so, in place of the multiplayer screen; `onClose` brings the menu
--- back.
function ShowRequired(onClose)
    ShowAvailable(__update_status(), true, onClose)
end

--- Keeps track of whether the menu shows, so nothing comes up over a lobby.
local function WatchMenu()
    local menu = import("/lua/ui/menus/main.lua")
    local hide, show = menu.MenuHide, menu.MenuShow
    if hide and show then
        menu.MenuHide = function(callback)
            menuShown = false
            return hide(callback)
        end
        menu.MenuShow = function()
            menuShown = true
            return show()
        end
    end
end

--- Once the menu shows with nothing over it, slides it away as FAF's own
--- screens do and calls `show` with what brings it back.
local function OverMenu(show)
    while dialog or not menuShown or not GetPreference("profile.current") do
        WaitSeconds(0.25)
    end
    local menu = import("/lua/ui/menus/main.lua")
    local function Back()
        menu.MenuShow()
        menu.SetEscapeHandle(menu.ButtonExit)
    end
    if menu.MenuHide and menu.MenuShow then
        menu.MenuHide(function() show(Back) end)
    else
        show()
    end
end

--- The main menu has opened (`front_end.lua`): says what came of the last
--- update, then looks for a newer version.
function Start()
    -- FAF's opening animation first.
    WaitSeconds(2)
    WatchMenu()
    -- This version got this far: it works.
    local notice = __update_ready()
    if notice then
        OverMenu(function(back) ShowNotice(notice, back) end)
    end
    if not __update_automatic() or Prefs.GetOption('update_check') == 0 then
        return
    end
    __update_check(false)
    local status = __update_status()
    while status.state == 'checking' do
        WaitSeconds(0.1)
        status = __update_status()
    end
    if status.state ~= 'available' or status.asked then
        return
    end
    if status.minimum or __update_saved().skipped ~= status.latest then
        OverMenu(function(back) ShowAvailable(status, status.minimum, back) end)
    end
end
