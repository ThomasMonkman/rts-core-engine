
-- Engine hook: FAF turns the briefing's Launch button off (FAF plays the
-- campaign in co-op). The campaign runs here on the base game's own Lua
-- (`--game-type base`), so Launch says so instead of doing nothing. The
-- button is a local of CreateUI: it's caught as UIUtil makes it.
do
    local Base = CreateUI
    local RealUIUtil = UIUtil
    local LaunchLabel = "<LOC opbrief_0003>Launch"

    local function ExplainLaunch(self)
        local dialog = RealUIUtil.ShowInfoDialog(self:GetParent(),
            "The campaign only works on the base game's own code, not FAF's.\n\n"
            .. "To play it, start the game with \"Play Base Game\" (beside the program),\n"
            .. "or from the command line with the flag \"--game-type base\".", "<LOC _Ok>")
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
