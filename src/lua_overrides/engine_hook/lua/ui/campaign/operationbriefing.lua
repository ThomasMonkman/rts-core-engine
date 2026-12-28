
-- Engine hook: FAF turns the briefing's Launch button off (FAF plays the
-- campaign in co-op). The campaign runs here on the base game's own Lua
-- (`--game-type base`), or as FAF does in co-op (`--game-type
-- faf-coop-campaigns`, whose Campaign button opens coopcampaigns.lua), so
-- Launch names both instead of doing nothing. The button is a local of
-- CreateUI: it's caught as UIUtil makes it.
do
    local Base = CreateUI
    local RealUIUtil = UIUtil
    local LaunchLabel = "<LOC opbrief_0003>Launch"

    local function ExplainLaunch(self)
        local dialog = RealUIUtil.ShowInfoDialog(self:GetParent(),
            "FAF doesn't play the campaign from this menu. There are two ways to play it:\n\n"
            .. "The original campaign, alone: start with \"Play Base Game\" (beside the program), or the flag \"--game-type base\".\n\n"
            .. "FAF's co-op version, alone or with friends: start with \"Play FAF Co-op\", or the flag \"--game-type faf-coop-campaigns\", then open Campaign: it lists every co-op campaign.", "<LOC _Ok>")
        dialog.Depth:Set(GetFrame(0):GetTopmostDepth() + 1)
    end

    function CreateUI(parent, scenarioPath)
        local launch
        UIUtil = setmetatable({
            CreateButtonStd = function(...)
                local button = RealUIUtil.CreateButtonStd(...)
                if select(3, ...) == LaunchLabel then
                    launch = button
                end
                return button
            end,
        }, { __index = RealUIUtil })
        local ok, err = pcall(Base, parent, scenarioPath)
        UIUtil = RealUIUtil
        if not ok then
            error(err, 0)
        end
        if launch then
            launch:Enable()
            launch.OnClick = ExplainLaunch
        end
    end
end
