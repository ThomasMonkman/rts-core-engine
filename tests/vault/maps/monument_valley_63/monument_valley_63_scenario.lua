version = 3
-- A 63-player showcase on Adaptive Monument Valley's terrain (the engine's
-- army limit is 63). Terrain, props, markers and resources are the original
-- map's (its .scmap and _save.lua); start positions 13-63 are added by this
-- map's script on flat dry ground, spread out from the original 12.
ScenarioInfo = {
    name = "Monument Valley 63",
    description = "63-player showcase on Adaptive Monument Valley's terrain (by svenni_badbwoi). Start positions 13-63 are placed by the script.",
    preview = '',
    map_version = 1,
    type = 'skirmish',
    starts = true,
    size = {512, 512},
    map = '/maps/adaptive_monument_valley.v0005/adaptive_monument_valley.scmap',
    save = '/maps/adaptive_monument_valley.v0005/adaptive_monument_valley_save.lua',
    script = '/maps/monument_valley_63/monument_valley_63_script.lua',
    norushradius = 30,
    Configurations = {
        ['standard'] = {
            teams = {
                {
                    name = 'FFA',
                    armies = {'ARMY_1', 'ARMY_2', 'ARMY_3', 'ARMY_4', 'ARMY_5', 'ARMY_6', 'ARMY_7', 'ARMY_8', 'ARMY_9', 'ARMY_10', 'ARMY_11', 'ARMY_12', 'ARMY_13', 'ARMY_14', 'ARMY_15', 'ARMY_16', 'ARMY_17', 'ARMY_18', 'ARMY_19', 'ARMY_20', 'ARMY_21', 'ARMY_22', 'ARMY_23', 'ARMY_24', 'ARMY_25', 'ARMY_26', 'ARMY_27', 'ARMY_28', 'ARMY_29', 'ARMY_30', 'ARMY_31', 'ARMY_32', 'ARMY_33', 'ARMY_34', 'ARMY_35', 'ARMY_36', 'ARMY_37', 'ARMY_38', 'ARMY_39', 'ARMY_40', 'ARMY_41', 'ARMY_42', 'ARMY_43', 'ARMY_44', 'ARMY_45', 'ARMY_46', 'ARMY_47', 'ARMY_48', 'ARMY_49', 'ARMY_50', 'ARMY_51', 'ARMY_52', 'ARMY_53', 'ARMY_54', 'ARMY_55', 'ARMY_56', 'ARMY_57', 'ARMY_58', 'ARMY_59', 'ARMY_60', 'ARMY_61', 'ARMY_62', 'ARMY_63'}
                },
            },
        },
    },
}
