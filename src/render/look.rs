//! The look: which game's unit shading the renderer draws. The base game,
//! FAF and LOUD each ship a `mesh.fx` that binds different pixel shaders to
//! the same technique names, and textures made for those shaders (FAF's
//! `anisotropiclookup.dds` is a lookup table for its physically based
//! lighting; the base game's file at that path is a highlight ramp). So
//! the look follows the mounted data unless the player picks one.

use crate::engine::vfs::Vfs;

/// The mounted effect file the look is read from.
const MESH_FX: &str = "/effects/mesh.fx";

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
mod tests {
    use super::*;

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

    /// Each game's own `mesh.fx`, where it is on disk beside the repo.
    #[test]
    fn reads_the_real_files() {
        let cases = [
            ("../fa/effects/mesh.fx", Look::Faf),
            ("../original supreme commander unpacked/gamedata/effects/mesh.fx", Look::Classic),
            ("../Supreme Commander Forged Alliance/Git-LOUD/gamedata/effects/effects/mesh.fx", Look::Loud),
        ];
        for (path, look) in cases {
            if let Ok(source) = std::fs::read(path) {
                assert_eq!(Look::of_mesh_fx(&source), look, "{path}");
            }
        }
    }
}
