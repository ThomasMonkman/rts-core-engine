
-- Engine hook: with FAF's co-op mod (`--game-type faf-coop-campaigns`) the
-- main menu's Campaign button opens FAF's co-op campaigns. FAF's own screen
-- lists the retail campaign, which it doesn't play.
do
    local CreateRetailUI = CreateUI

    function CreateUI()
        local Coop = import('/lua/ui/campaign/coopcampaigns.lua')
        if Coop.IsCoop() then
            return Coop.CreateUI()
        end
        return CreateRetailUI()
    end
end
