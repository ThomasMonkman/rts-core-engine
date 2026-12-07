-- Names the mod's technique on every level of detail of the UEF tech 1 tank's mesh. The engine
-- draws a mesh whose ShaderName is "ExampleHologram" with shaders/mesh/ExampleHologram.wesl.
do
    local OldModBlueprints = ModBlueprints
    function ModBlueprints(all)
        OldModBlueprints(all)
        local mesh = all.Mesh['/units/uel0201/uel0201_mesh']
        if mesh and mesh.LODs then
            for _, lod in mesh.LODs do
                lod.ShaderName = 'ExampleHologram'
            end
        end
    end
end
