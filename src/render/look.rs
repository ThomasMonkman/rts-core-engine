//! The look: which game's unit shading the renderer draws. The base game,
//! FAF and LOUD each ship a `mesh.fx` that binds different pixel shaders to
//! the same technique names, and textures made for those shaders (FAF's
//! `anisotropiclookup.dds` is a lookup table for its physically based
//! lighting; the base game's file at that path is a highlight ramp). So
//! the look follows the mounted data unless the player picks one.

use crate::engine::vfs::Vfs;

/// The mounted effect file the look is read from.
const MESH_FX: &str = "/effects/mesh.fx";
const PARTICLE_FX: &str = "/effects/particle.fx";

/// Whether a `particle.fx` is Nomads': its pixel shaders recolour an effect
/// to the army's colour when a ramp row, a beam's `UShift` or a trail's
/// `Size` holds a hue (`army_tint` in `particles.wesl`).
pub fn tints_by_army(particle_fx: &[u8]) -> bool {
    particle_fx.windows(10).any(|w| w == b"FactionHue")
}

/// Whether the mounted data's particles are recoloured by army.
pub fn army_tinted_particles(vfs: &Vfs) -> bool {
    vfs.read(PARTICLE_FX).is_ok_and(|source| tints_by_army(&source))
}

/// One game's unit shading. The value is what the shaders read
/// (`Globals::graphics.y`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// The base game's: Lambert, a Phong highlight and an environment cube
    /// at High and Medium.
    Classic = 0,
    /// FAF's: physically based at High, the base game's High shaders at
    /// Medium.
    Faf = 1,
    /// LOUD's: the base game's, with its own High shaders for the four
    /// factions' units (the `_02` variants) and its cloak, phasing and
    /// time dilation techniques.
    Loud = 2,
}

impl Look {
    /// The look a `mesh.fx` was written for, from pixel shaders only it
    /// has: FAF's `PBR_UEF_PS`, LOUD's `NormalMappedPS_02`.
    pub fn of_mesh_fx(source: &[u8]) -> Self {
        let has = |name: &[u8]| source.windows(name.len()).any(|w| w == name);
        if has(b"PBR_UEF_PS") {
            Look::Faf
        } else if has(b"NormalMappedPS_02") {
            Look::Loud
        } else {
            Look::Classic
        }
    }

    /// The look of the mounted data. FAF's when no `mesh.fx` is mounted:
    /// what the renderer drew before it had looks.
    pub fn detect(vfs: &Vfs) -> Self {
        vfs.read(MESH_FX).map_or(Look::Faf, |source| Self::of_mesh_fx(&source))
    }

    /// A console or option value: `auto` (follow the data, `None`),
    /// `classic`, `faf` or `loud`. `None` for anything else.
    pub fn parse(value: &str) -> Option<Option<Self>> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(None),
            "classic" => Some(Some(Look::Classic)),
            "faf" => Some(Some(Look::Faf)),
            "loud" => Some(Some(Look::Loud)),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Look::Classic => "classic",
            Look::Faf => "faf",
            Look::Loud => "loud",
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Real `mesh.fx` sources (FAF, Classic from `effects.scd`, and LOUD if
    /// installed in the game folder). `None` only when skipping
    /// (`RTS_SKIP_DATA_TESTS=1`).
    pub(crate) fn real_mesh_fx(what: &str) -> Option<Vec<(Look, String, Vec<u8>)>> {
        let game = rts_core_engine::test_data::require_game_dir(what)?;
        let mut sources = vec![
            (Look::Faf, "FAF's effects/mesh.fx".to_owned(), rts_core_engine::test_data::require_fa_file(what, "effects/mesh.fx")?),
            (
                Look::Classic,
                format!("{}/gamedata/effects.scd:effects/mesh.fx", game.display()),
                rts_core_engine::test_data::require_scd(what, "effects.scd", "effects/mesh.fx")?,
            ),
        ];
        let loud = game.join("Git-LOUD/gamedata/effects/effects/mesh.fx");
        if loud.is_file() {
            let bytes = std::fs::read(&loud).unwrap_or_else(|e| panic!("{}: {e}", loud.display()));
            sources.push((Look::Loud, loud.display().to_string(), bytes));
        }
        Some(sources)
    }

    #[test]
    fn reads_the_look_from_mesh_fx() {
        assert_eq!(Look::of_mesh_fx(b"float4 NormalMappedPS( NORMALMAPPED_VERTEX vertex )"), Look::Classic);
        assert_eq!(Look::of_mesh_fx(b"float4 NormalMappedPS_02( ... )\nfloat4 NormalMappedPS( ... )"), Look::Loud);
        assert_eq!(Look::of_mesh_fx(b"float4 NormalMappedPS( ... )\nfloat4 PBR_UEF_PS( ... )"), Look::Faf);
    }

    #[test]
    fn parses_the_console_value() {
        assert_eq!(Look::parse("Auto"), Some(None));
        assert_eq!(Look::parse(" classic "), Some(Some(Look::Classic)));
        assert_eq!(Look::parse("FAF"), Some(Some(Look::Faf)));
        assert_eq!(Look::parse("loud"), Some(Some(Look::Loud)));
        assert_eq!(Look::parse("pbr"), None);
    }

    /// Each game's own `mesh.fx` (FAF, Classic from `effects.scd`, and LOUD if
    /// installed in the game folder).
    #[test]
    fn reads_the_real_files() {
        let Some(sources) = real_mesh_fx("look mesh.fx") else {
            return;
        };
        for (look, path, source) in sources {
            assert_eq!(Look::of_mesh_fx(&source), look, "{path}");
        }
    }

    /// Nomads' `particle.fx` recolours by army; FAF's and the base game's
    /// don't.
    #[test]
    fn only_nomads_particles_take_army_colours() {
        assert!(tints_by_army(b"float FactionHue = (inData.mTex1.y - 361) / 60;"));
        assert!(!tints_by_army(b"o.color = tex2D(ParticleSampler0,inData.mTex0) * tex2D(ParticleSampler1,inData.mTex1);"));
        if let Ok(source) = std::fs::read("../nomads/effects/particle.fx") {
            assert!(tints_by_army(&source), "../nomads/effects/particle.fx");
        }
        let Some(classic) = rts_core_engine::test_data::require_scd("particle.fx", "effects.scd", "effects/particle.fx") else {
            return;
        };
        assert!(!tints_by_army(&classic), "gamedata/effects.scd:effects/particle.fx");
        let Some(faf) = rts_core_engine::test_data::require_fa_file("particle.fx", "effects/particle.fx") else {
            return;
        };
        assert!(!tints_by_army(&faf), "FAF's effects/particle.fx");
    }
}
