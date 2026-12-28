
-- Engine hook: a version the developers no longer allow online (the newest
-- release's `update-policy.json`) is told to update instead of getting the
-- multiplayer screen (`/lua/ui/menus/updater.lua`). `__net_create` refuses
-- it a lobby too.
do
    local CreateUIForAnyVersion = CreateUI
    function CreateUI(over, exitBehavior)
        local Updater = import("/lua/ui/menus/updater.lua")
        if Updater.OnlineBlocked() then
            Updater.ShowRequired(exitBehavior)
            return
        end
        return CreateUIForAnyVersion(over, exitBehavior)
    end
end
