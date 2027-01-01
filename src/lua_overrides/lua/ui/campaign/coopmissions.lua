-- FAF's co-op campaigns: what the campaign screen (coopcampaigns.lua) lists,
-- in its order. Only data, no code: it is read on its own, not imported.
--
-- FAF's co-op mod can bring its own list, and it is used instead of this one:
-- `/mods/coop/campaigns.lua`, in this format (docs/guides/coop-mission-list.md).
--
-- A campaign:
--   name      what the screen shows
--   tag       whose campaign it is: 'UEF', 'CYBRAN', 'AEON', 'SERAPHIM',
--             'OFFICIAL' or 'CUSTOM'
--   numbered  its missions are played in order, and show their number
--   others    installed missions this list doesn't name are added to it
--   missions  its missions
--
-- A mission:
--   folder    its map folder in FAForever/faf-coop-maps
--   name      what the screen shows
--   version   a version FAF's map vault has. It needn't be the newest: a
--             download looks for the ones after it
--
-- (Versions: the newest in the vault on 2026-12-28.)
Campaigns = {
    {
        name = 'Vanilla UEF Campaign',
        tag = 'UEF',
        numbered = true,
        missions = {
            { folder = 'SCCA_Coop_E01', name = 'Black Earth', version = 24 },
            { folder = 'SCCA_Coop_E02', name = 'Snow Blind', version = 21 },
            { folder = 'SCCA_Coop_E03', name = 'Metal Shark', version = 23 },
            { folder = 'SCCA_Coop_E04', name = 'Vaccine', version = 22 },
            { folder = 'SCCA_Coop_E05', name = 'Forge', version = 24 },
            { folder = 'SCCA_Coop_E06', name = 'Stone Wall', version = 23 },
        },
    },
    {
        name = 'Vanilla Cybran Campaign',
        tag = 'CYBRAN',
        numbered = true,
        missions = {
            { folder = 'SCCA_Coop_R01', name = 'Liberation', version = 20 },
            { folder = 'SCCA_Coop_R02', name = 'Artifact', version = 21 },
            { folder = 'SCCA_Coop_R03', name = 'Defrag', version = 21 },
            { folder = 'SCCA_Coop_R04', name = 'Mainframe Tango', version = 21 },
            { folder = 'SCCA_Coop_R05', name = 'Unlock', version = 23 },
            { folder = 'SCCA_Coop_R06', name = 'Freedom', version = 23 },
        },
    },
    {
        name = 'Vanilla Aeon Campaign',
        tag = 'AEON',
        numbered = true,
        missions = {
            { folder = 'SCCA_Coop_A01', name = 'Joust', version = 18 },
            { folder = 'SCCA_Coop_A02', name = 'Machine Purge', version = 23 },
            { folder = 'SCCA_Coop_A03', name = 'High Tide', version = 23 },
            { folder = 'SCCA_Coop_A04', name = 'Entity', version = 23 },
            { folder = 'SCCA_Coop_A05', name = 'Shining Star', version = 26 },
            { folder = 'SCCA_Coop_A06', name = 'Beginnings', version = 26 },
        },
    },
    {
        name = 'Forged Alliance Campaign',
        tag = 'OFFICIAL',
        numbered = true,
        missions = {
            { folder = 'X1CA_Coop_001', name = 'Black Day', version = 30 },
            { folder = 'X1CA_Coop_002', name = 'Dawn', version = 25 },
            { folder = 'X1CA_Coop_003', name = 'Red Flag', version = 24 },
            { folder = 'X1CA_Coop_004', name = 'Meltdown', version = 23 },
            { folder = 'X1CA_Coop_005', name = 'Mind Games', version = 24 },
            { folder = 'X1CA_Coop_006', name = 'Overlord', version = 24 },
        },
    },
    {
        name = 'Coalition Campaign',
        tag = 'CUSTOM',
        numbered = true,
        missions = {
            { folder = 'FAF_Coop_Operation_Blockade', name = 'Blockade', version = 5 },
            { folder = 'FAF_Coop_Operation_Holy_Raid', name = 'Holy Raid', version = 4 },
            { folder = 'FAF_Coop_Operation_Golden_Crystals', name = 'Golden Crystals', version = 4 },
            { folder = 'FAF_Coop_Operation_Rebels_Rest', name = "Rebel's Rest", version = 2 },
            { folder = 'FAF_Coop_Operation_Red_Revenge', name = 'Red Revenge', version = 2 },
        },
    },
    {
        name = 'Seraphim Campaign',
        tag = 'SERAPHIM',
        numbered = true,
        missions = {
            { folder = 'FAF_Coop_Operation_Yath_Aez', name = 'Yath-Aez', version = 7 },
            { folder = 'FAF_Coop_Operation_Tha_Atha_Aez', name = 'Tha-Atha-Aez', version = 16 },
            { folder = 'FAF_Coop_Operation_Uhthe_Thuum_QAI', name = 'Uhthe-Thuum-QAI', version = 7 },
            { folder = 'FAF_Coop_Operation_Ioz_Shavoh_Kael', name = 'Ioz-Shavoh-Kael', version = 6 },
            { folder = 'FAF_Coop_Operation_Overlord_Surth_Velsok', name = 'Overlord Surth-Velsok', version = 2 },
        },
    },
    {
        name = 'Standalone missions',
        tag = 'CUSTOM',
        others = true,
        missions = {
            { folder = 'FAF_Coop_Prothyon_16', name = 'Prothyon - 16', version = 21 },
            { folder = 'FAF_Coop_Operation_Rescue', name = 'Operation Rescue', version = 8 },
            { folder = 'FAF_Coop_Theta_Civilian_Rescue', name = 'Theta Civilian Rescue', version = 16 },
            { folder = 'FAF_Coop_Novax_Station_Assault', name = 'Novax Station Assault', version = 14 },
            { folder = 'FAF_Coop_Fort_Clarke_Assault', name = 'Fort Clarke Assault', version = 21 },
            { folder = 'FAF_Coop_Operation_Tight_Spot', name = 'Operation Tight Spot', version = 4 },
            { folder = 'FAF_Coop_Havens_Invasion', name = "Haven's Invasion", version = 7 },
            { folder = 'FAF_Coop_Operation_Trident', name = 'Operation Trident', version = 5 },
        },
    },
}
