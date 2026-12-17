//! Which pixel shader a mesh technique draws with, by look and Fidelity: a
//! transcription of the games' `mesh.fx`, whose technique blocks
//! (`Unit_HighFidelity`, `Unit_MedFidelity`, ...) each name one. The
//! shaders hold no such choice: [`table`] goes to them each frame
//! (`Globals::mesh_ps`) and `fs_mesh` switches on the id it finds there.
//! `matches_the_mounted_mesh_fx` reads the real files and checks this
//! table against them, so a technique FAF re-points shows up as a failing
//! test, not as a picture someone has to notice.

use super::look::Look;
use crate::engine::api::mesh::Shading;

/// A pixel shader of `models.wesl`'s unit pass: its colour function and
/// the glow it writes. The values are the shader's `PS_*` constants
/// (`shader_constants_match`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Ps {
    /// `NormalMappedTerrainPS` (rocks), and anything without a row.
    NormalMappedTerrain = 0,
    /// FAF's physically based set.
    PbrUef = 1,
    PbrCybran = 2,
    PbrAeon = 3,
    PbrSeraphim = 4,
    PbrAeonCzar = 5,
    /// `NormalMappedPS(maskAlbedo, glow)`: the base game's UEF units.
    NormalMappedTeam = 6,
    /// `NormalMappedInsectPS`: the base game's Cybran units.
    Insect = 7,
    /// `AeonPS`: the base game's Aeon units.
    Aeon = 8,
    /// `UnitFalloffPS`: the base game's Seraphim units.
    UnitFalloff = 9,
    /// The Low Fidelity set.
    ColorMaskLow = 10,
    UnitFalloffLow = 11,
    VertexNormalLow = 12,
    WreckageLow = 13,
    BlackenedLow = 14,
    AeonBuildPuddleLow = 15,
    /// `FlatPS`.
    Flat = 16,
    /// `NormalMappedMetalPS`.
    Metal = 17,
    /// `VertexNormalPS_HighFidelity`.
    VertexNormal = 18,
    /// `NormalMappedPS(false, false)`: props and trees.
    NormalMapped = 19,
    /// `NormalMappedPS(false, true)`: the same, its specular blue glowing.
    NormalMappedGlow = 20,
    /// `WreckagePS`.
    Wreckage = 21,
    /// `BlackenedNormalMappedPS`.
    Blackened = 22,
    /// `PBR_AeonBuildPuddlePS` (FAF).
    AeonBuildPuddlePbr = 23,
    /// `AeonBuildPuddlePS` (the base game's, FAF's Medium).
    AeonBuildPuddle = 24,
    /// `MapImagerPS0`.
    MapImager = 25,
    /// `ClutterPS`.
    Clutter = 26,
    /// LOUD's High set, on its own light (`ComputeLight_02`).
    /// `NormalMappedPS_02`: its UEF units.
    NormalMappedTeamLoud = 27,
    /// `NormalMappedInsectPS_02`: its Cybran units.
    InsectLoud = 28,
    /// `AeonPS_02`: its Aeon units.
    AeonLoud = 29,
    /// `UnitFalloffPS_02`: its Seraphim units.
    UnitFalloffLoud = 30,
}

#[cfg(test)]
impl Ps {
    /// Every pixel shader with its `models.wesl` constant.
    pub const ALL: &[(Ps, &str)] = &[
        (Ps::NormalMappedTerrain, "PS_NORMAL_MAPPED_TERRAIN"),
        (Ps::PbrUef, "PS_PBR_UEF"),
        (Ps::PbrCybran, "PS_PBR_CYBRAN"),
        (Ps::PbrAeon, "PS_PBR_AEON"),
        (Ps::PbrSeraphim, "PS_PBR_SERAPHIM"),
        (Ps::PbrAeonCzar, "PS_PBR_AEON_CZAR"),
        (Ps::NormalMappedTeam, "PS_NORMAL_MAPPED_TEAM"),
        (Ps::Insect, "PS_INSECT"),
        (Ps::Aeon, "PS_AEON"),
        (Ps::UnitFalloff, "PS_UNIT_FALLOFF"),
        (Ps::ColorMaskLow, "PS_COLOR_MASK_LOW"),
        (Ps::UnitFalloffLow, "PS_UNIT_FALLOFF_LOW"),
        (Ps::VertexNormalLow, "PS_VERTEX_NORMAL_LOW"),
        (Ps::WreckageLow, "PS_WRECKAGE_LOW"),
        (Ps::BlackenedLow, "PS_BLACKENED_LOW"),
        (Ps::AeonBuildPuddleLow, "PS_AEON_BUILD_PUDDLE_LOW"),
        (Ps::Flat, "PS_FLAT"),
        (Ps::Metal, "PS_METAL"),
        (Ps::VertexNormal, "PS_VERTEX_NORMAL"),
        (Ps::NormalMapped, "PS_NORMAL_MAPPED"),
        (Ps::NormalMappedGlow, "PS_NORMAL_MAPPED_GLOW"),
        (Ps::Wreckage, "PS_WRECKAGE"),
        (Ps::Blackened, "PS_BLACKENED"),
        (Ps::AeonBuildPuddlePbr, "PS_AEON_BUILD_PUDDLE_PBR"),
        (Ps::AeonBuildPuddle, "PS_AEON_BUILD_PUDDLE"),
        (Ps::MapImager, "PS_MAP_IMAGER"),
        (Ps::Clutter, "PS_CLUTTER"),
        (Ps::NormalMappedTeamLoud, "PS_NORMAL_MAPPED_TEAM_LOUD"),
        (Ps::InsectLoud, "PS_INSECT_LOUD"),
        (Ps::AeonLoud, "PS_AEON_LOUD"),
        (Ps::UnitFalloffLoud, "PS_UNIT_FALLOFF_LOUD"),
    ];
}

/// The environment cube a technique reflects: mesh.fx's `string
/// environment` annotation, naming one of the cubes the map lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Env {
    /// The map's `<default>` cube: no annotation.
    Default = 0,
    /// `<aeon>`.
    Aeon = 1,
    /// `<seraphim>`.
    Seraphim = 2,
}

/// The environment cube `technique` reflects, by its mesh.fx block for the
/// look and the Fidelity option (not the tier: the base game's Seraphim
/// blocks all name their cube). FAF's ship techniques name `<water>`, which
/// isn't bound: they reflect the default one.
pub fn environment(look: Look, fidelity: u8, technique: Shading) -> Env {
    use Shading as S;
    match (look, fidelity.min(2), technique) {
        // The base game (LOUD has the same blocks, and its stunned ones).
        (Look::Classic | Look::Loud, 2, S::Aeon) => Env::Aeon,
        (Look::Loud, 2, S::StunnedAeon) => Env::Aeon,
        (Look::Classic | Look::Loud, _, S::Seraphim | S::PhaseShieldSeraphim) => Env::Seraphim,
        (Look::Loud, _, S::StunnedSeraphim) => Env::Seraphim,
        // FAF: its Seraphim High (the physically based one) has no cube.
        (Look::Faf, 0 | 1, S::Seraphim | S::PhaseShieldSeraphim | S::StunnedSeraphim) => Env::Seraphim,
        _ => Env::Default,
    }
}

/// Slots in [`table`]: one per [`Shading`] value, with room to grow.
pub const SLOTS: usize = 64;

/// The tier of `mesh.fx` techniques the look draws at a Fidelity (0 low,
/// 1 medium, 2 high), which the build-in shaders also read
/// (`Globals::graphics.z`). Only FAF has a High tier of its own: the base
/// game's High binds the pixel shaders FAF kept as its Medium, and so does
/// LOUD's but for its four unit techniques (`pixel_shader` names their
/// `_02` shaders), so both draw High as tier 1.
pub fn tier(look: Look, fidelity: u8) -> u8 {
    match look {
        Look::Faf => fidelity.min(2),
        Look::Classic | Look::Loud => fidelity.min(1),
    }
}

/// The pixel shader `technique` draws with: its `mesh.fx` block for the
/// look and Fidelity.
pub fn pixel_shader(look: Look, fidelity: u8, technique: Shading) -> Ps {
    use Shading as S;
    // LOUD's High: its own shaders for the four unit techniques alone (its
    // stunned and phase shield blocks keep the base game's).
    if look == Look::Loud && fidelity >= 2 {
        match technique {
            S::Uef => return Ps::NormalMappedTeamLoud,
            S::Cybran => return Ps::InsectLoud,
            S::Aeon => return Ps::AeonLoud,
            S::Seraphim => return Ps::UnitFalloffLoud,
            _ => {}
        }
    }
    // The two-pass techniques' first pass is their faction's unit shader.
    let technique = match technique {
        // (LOUD's Aeon and Cybran phase shields: the UEF one.)
        S::PhaseShieldAeon | S::PhaseShieldCybran if look == Look::Loud => S::Uef,
        S::PhaseShieldUef | S::StunnedUef => S::Uef,
        S::PhaseShieldCybran | S::StunnedCybran => S::Cybran,
        S::PhaseShieldAeon | S::StunnedAeon => S::Aeon,
        S::PhaseShieldSeraphim | S::StunnedSeraphim => S::Seraphim,
        other => other,
    };
    match (tier(look, fidelity), technique) {
        // Low Fidelity.
        (0, S::Uef | S::Cybran | S::Aeon | S::AeonCzar | S::Metal) => Ps::ColorMaskLow,
        (0, S::Seraphim) => Ps::UnitFalloffLow,
        (0, S::VertexNormal | S::NormalMapped | S::NormalMappedGlow) => Ps::VertexNormalLow,
        (0, S::Wreckage) => Ps::WreckageLow,
        (0, S::Blackened) => Ps::BlackenedLow,
        (0, S::AeonBuildPuddle) => Ps::AeonBuildPuddleLow,
        // The base game's unit shaders: its High and Medium, FAF's Medium.
        (1, S::Uef) => Ps::NormalMappedTeam,
        (1, S::Cybran) => Ps::Insect,
        // (The base game's High `AeonCZARPS` isn't ported: its Medium's.)
        (1, S::Aeon | S::AeonCzar) => Ps::Aeon,
        (1, S::Seraphim) => Ps::UnitFalloff,
        (1, S::AeonBuildPuddle) => Ps::AeonBuildPuddle,
        // FAF's High.
        (_, S::Uef) => Ps::PbrUef,
        (_, S::Cybran) => Ps::PbrCybran,
        (_, S::Aeon) => Ps::PbrAeon,
        (_, S::Seraphim) => Ps::PbrSeraphim,
        (_, S::AeonCzar) => Ps::PbrAeonCzar,
        (_, S::AeonBuildPuddle) => Ps::AeonBuildPuddlePbr,
        // One shader at every tier they have.
        (_, S::Flat) => Ps::Flat,
        (_, S::Metal) => Ps::Metal,
        (_, S::VertexNormal) => Ps::VertexNormal,
        (_, S::NormalMapped) => Ps::NormalMapped,
        (_, S::NormalMappedGlow) => Ps::NormalMappedGlow,
        (_, S::Wreckage) => Ps::Wreckage,
        (_, S::Blackened) => Ps::Blackened,
        (_, S::MapImager) => Ps::MapImager,
        (_, S::Clutter) => Ps::Clutter,
        _ => Ps::NormalMappedTerrain,
    }
}

/// Every [`Shading`], at its own value's index.
pub(super) const TECHNIQUES: [Shading; 56] = {
    use Shading as S;
    [
        S::Basic,
        S::Uef,
        S::Cybran,
        S::Aeon,
        S::Seraphim,
        S::AeonCzar,
        S::VertexNormal,
        S::NormalMapped,
        S::NormalMappedTerrain,
        S::ShieldUef,
        S::ShieldCybran,
        S::ShieldAeon,
        S::ShieldSeraphim,
        S::ShieldFill,
        S::NormalMappedGlow,
        S::Wreckage,
        S::Blackened,
        S::AeonBuildPuddle,
        S::Flat,
        S::Metal,
        S::Effect,
        S::Explosion,
        S::Cloud,
        S::OuterCloud,
        S::NukeUef,
        S::NukeEmp,
        S::NukeQuantum,
        S::PhalanxEffect,
        S::UefQuantumGate,
        S::ShieldImpact,
        S::CybranShieldImpact,
        S::GlassAlpha,
        S::AlphaFade,
        S::Cloak,
        S::PhaseShieldUef,
        S::PhaseShieldAeon,
        S::PhaseShieldCybran,
        S::PhaseShieldSeraphim,
        S::StunnedUef,
        S::StunnedCybran,
        S::StunnedAeon,
        S::StunnedSeraphim,
        S::CommandFeedback,
        S::CommandFeedback2,
        S::RallyPoint,
        S::MapImager,
        S::Clutter,
        S::CommandFeedback3,
        S::LoudCloak,
        S::ShieldTdf,
        S::ShieldPhasing,
        S::LoudCloakUef,
        S::LoudCloakAeon,
        S::LoudCloakSeraphim,
        S::ShieldPhasingSeraphim,
        S::SonanceFade,
    ]
};

/// The pixel shader and environment cube of every technique for a look
/// and Fidelity, as the shaders read them: slot `Shading as u8`, four to a
/// vector, the pixel shader in the low byte and the cube above it.
pub fn table(look: Look, fidelity: u8) -> [[u32; 4]; SLOTS / 4] {
    let mut out = [[0u32; 4]; SLOTS / 4];
    for technique in TECHNIQUES {
        let slot = technique as u8 as usize;
        out[slot / 4][slot % 4] = pixel_shader(look, fidelity, technique) as u32 | (environment(look, fidelity, technique) as u32) << 8;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn techniques_sit_at_their_own_index() {
        for (index, technique) in TECHNIQUES.iter().enumerate() {
            assert_eq!(*technique as u8 as usize, index, "{technique:?}");
        }
        assert!(TECHNIQUES.len() <= SLOTS);
    }

    /// `models.wesl`'s `PS_*` constants are [`Ps`]'s values, each declared
    /// once.
    #[test]
    fn shader_constants_match() {
        let source = include_str!("shaders/models.wesl");
        let mut declared = Vec::new();
        for line in source.lines() {
            let Some(rest) = line.strip_prefix("const PS_") else { continue };
            let (name, value) = rest.split_once(": u32 = ").expect("a u32 constant");
            let value: u32 = value.trim_end_matches(';').trim_end_matches('u').parse().expect("its value");
            declared.push((format!("PS_{name}"), value));
        }
        let ours: Vec<(String, u32)> = Ps::ALL.iter().map(|(ps, name)| (name.to_string(), *ps as u32)).collect();
        assert_eq!(declared, ours);
        for (index, (ps, _)) in Ps::ALL.iter().enumerate() {
            assert_eq!(*ps as usize, index, "{ps:?}");
        }
    }

    #[test]
    fn the_looks_differ_only_at_high() {
        for technique in TECHNIQUES {
            for fidelity in 0..2 {
                assert_eq!(pixel_shader(Look::Faf, fidelity, technique), pixel_shader(Look::Classic, fidelity, technique), "{technique:?} at {fidelity}");
            }
            assert_eq!(pixel_shader(Look::Classic, 2, technique), pixel_shader(Look::Classic, 1, technique), "{technique:?}");
        }
        assert_eq!(pixel_shader(Look::Faf, 2, Shading::Uef), Ps::PbrUef);
        assert_eq!(pixel_shader(Look::Classic, 2, Shading::Uef), Ps::NormalMappedTeam);
        assert_eq!(pixel_shader(Look::Faf, 2, Shading::StunnedCybran), Ps::PbrCybran);
        assert_eq!(pixel_shader(Look::Faf, 0, Shading::MapImager), Ps::MapImager);
    }

    /// LOUD is the base game but for its four unit techniques at High (and
    /// two phase shields, which draw as the UEF one).
    #[test]
    fn loud_differs_from_classic_in_its_unit_techniques() {
        let own = [(Shading::Uef, Ps::NormalMappedTeamLoud), (Shading::Cybran, Ps::InsectLoud), (Shading::Aeon, Ps::AeonLoud), (Shading::Seraphim, Ps::UnitFalloffLoud)];
        for technique in TECHNIQUES {
            for fidelity in 0..3 {
                let loud = pixel_shader(Look::Loud, fidelity, technique);
                match own.iter().find(|(t, _)| *t == technique && fidelity == 2) {
                    Some((_, ps)) => assert_eq!(loud, *ps, "{technique:?}"),
                    None if matches!(technique, Shading::PhaseShieldAeon | Shading::PhaseShieldCybran) => assert_eq!(loud, pixel_shader(Look::Classic, fidelity, Shading::Uef), "{technique:?} at {fidelity}"),
                    None => assert_eq!(loud, pixel_shader(Look::Classic, fidelity, technique), "{technique:?} at {fidelity}"),
                }
            }
        }
    }

    /// One technique block of a `mesh.fx`: the technique it implements
    /// (`abstractTechnique`, else its own name), its fidelity (`None`: every
    /// one) and its first pass's pixel shader with its arguments.
    struct Block {
        technique: String,
        fidelity: Option<u8>,
        shader: String,
        args: Vec<String>,
        /// Its `string environment` (`<aeon>`, `<seraphim>`, `<water>`).
        environment: Option<String>,
        /// Draws into the sun's shadow map: its `renderStage` has
        /// `STAGE_DEPTH` and it names a `depthTechnique` (moho's
        /// `MeshRenderer::RenderDepth`, MohoEngine.dll 0x103a87de and
        /// 0x103a886e, skips a technique without either).
        shadow: bool,
    }

    /// The technique blocks of a `mesh.fx` (comments stripped).
    fn blocks(source: &str) -> Vec<Block> {
        let mut text = String::new();
        let mut rest = source;
        while let Some(at) = rest.find("//").into_iter().chain(rest.find("/*")).min() {
            text.push_str(&rest[..at]);
            rest = &rest[at..];
            let end = if rest.starts_with("//") { rest.find('\n').unwrap_or(rest.len()) } else { rest.find("*/").map_or(rest.len(), |e| e + 2) };
            rest = &rest[end..];
        }
        text.push_str(rest);
        let between = |s: &str, from: &str, to: char| s.find(from).map(|a| &s[a + from.len()..]).and_then(|s| s.find(to).map(|b| s[..b].trim().to_string()));
        let mut out = Vec::new();
        let mut rest = text.as_str();
        while let Some(at) = rest.find("technique ") {
            let before_ok = at == 0 || rest[..at].ends_with(char::is_whitespace);
            rest = &rest[at + "technique ".len()..];
            if !before_ok {
                continue;
            }
            let name: String = rest.trim_start().chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            let open = rest.find('{').expect("a technique body");
            let annotations = &rest[..open];
            let mut depth = 0;
            let mut close = open;
            for (i, c) in rest[open..].char_indices() {
                match c {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            close = open + i;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let body = &rest[open..close];
            rest = &rest[close..];
            let Some(compile) = body.find("PixelShader").and_then(|a| body[a..].find("compile").map(|b| &body[a + b + "compile".len()..])) else { continue };
            // `ps_2_0 Name( args )`.
            let call = compile.trim_start().split_once(char::is_whitespace).map_or("", |(_, call)| call);
            let shader = call.split('(').next().unwrap_or("").trim().to_string();
            let args = between(call, "(", ')').unwrap_or_default().split(',').map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect();
            let fidelity = between(annotations, "fidelity", ';').and_then(|f| match f.trim_start_matches('=').trim() {
                "FIDELITY_LOW" => Some(0),
                "FIDELITY_MEDIUM" => Some(1),
                "FIDELITY_HIGH" => Some(2),
                _ => None,
            });
            let technique = between(annotations, "abstractTechnique", ';').map(|t| t.trim_start_matches('=').trim().trim_matches('"').to_string()).unwrap_or(name);
            let environment = between(annotations, "environment", ';').map(|t| t.trim_start_matches('=').trim().trim_matches('"').to_string());
            let shadow = between(annotations, "renderStage", ';').is_some_and(|s| s.contains("STAGE_DEPTH")) && annotations.contains("depthTechnique");
            out.push(Block { technique, fidelity, shader, args, environment, shadow });
        }
        out
    }

    /// Our pixel shader for a `mesh.fx` one, by its name and (for
    /// `NormalMappedPS`) its `maskAlbedo` and `glow` arguments. `None`: one
    /// the unit pass doesn't draw (effects, shields, build-in), or not
    /// ported.
    fn ours(shader: &str, args: &[String]) -> Option<Ps> {
        let arg = |i: usize| args.get(i).is_some_and(|a| a == "true");
        Some(match shader {
            "PBR_UEF_PS" => Ps::PbrUef,
            "PBR_CybranPS" => Ps::PbrCybran,
            "PBR_AeonPS" => Ps::PbrAeon,
            "PBR_SeraphimPS" => Ps::PbrSeraphim,
            "PBR_AeonCZARPS" => Ps::PbrAeonCzar,
            "NormalMappedPS" if arg(0) => Ps::NormalMappedTeam,
            "NormalMappedPS" if arg(1) => Ps::NormalMappedGlow,
            "NormalMappedPS" => Ps::NormalMapped,
            "NormalMappedPS_02" if arg(0) => Ps::NormalMappedTeamLoud,
            "NormalMappedInsectPS_02" => Ps::InsectLoud,
            "AeonPS_02" => Ps::AeonLoud,
            "UnitFalloffPS_02" => Ps::UnitFalloffLoud,
            "NormalMappedInsectPS" => Ps::Insect,
            "AeonPS" => Ps::Aeon,
            "UnitFalloffPS" => Ps::UnitFalloff,
            "ColorMaskPS_LowFidelity" => Ps::ColorMaskLow,
            "LowFiUnitFalloffPS" => Ps::UnitFalloffLow,
            "VertexNormalPS_LowFidelity" => Ps::VertexNormalLow,
            "WreckagePS_LowFidelity" => Ps::WreckageLow,
            "BlackenedLoFiPS" => Ps::BlackenedLow,
            "AeonBuildPuddleLoFiPS" => Ps::AeonBuildPuddleLow,
            "FlatPS" => Ps::Flat,
            "NormalMappedMetalPS" => Ps::Metal,
            "VertexNormalPS_HighFidelity" => Ps::VertexNormal,
            "WreckagePS" => Ps::Wreckage,
            "BlackenedNormalMappedPS" => Ps::Blackened,
            "PBR_AeonBuildPuddlePS" => Ps::AeonBuildPuddlePbr,
            "AeonBuildPuddlePS" => Ps::AeonBuildPuddle,
            "MapImagerPS0" => Ps::MapImager,
            "ClutterPS" => Ps::Clutter,
            "NormalMappedTerrainPS" => Ps::NormalMappedTerrain,
            _ => return None,
        })
    }

    /// The techniques the unit pass draws by this table.
    const CHECKED: &[&str] = &[
        "Unit",
        "UEFNavy",
        "Insect",
        "CybranNavy",
        "Aeon",
        "AeonNavy",
        "Seraphim",
        "SeraphimNavy",
        "AeonCZAR",
        "VertexNormal",
        "NormalMappedAlpha",
        "UndulatingNormalMappedAlpha",
        "BloatingNormalMappedAlpha",
        "NormalMappedAlphaNoShadow",
        "NormalMappedTerrain",
        "NormalMappedGlow",
        "Wreckage",
        "BlackenedNormalMappedAlpha",
        "AeonBuildPuddle",
        "Flat",
        "Metal",
        "MapImager",
        "Clutter",
        "UnderwaterClutter",
        "UndulatingClutter",
        "UnderwaterUndulatingClutter",
        "PhaseShield",
        "AeonPhaseShield",
        "CybranPhaseShield",
        "SeraphimPersonalShield",
        "UnitStunned",
        "InsectStunned",
        "AeonStunned",
        "SeraphimStunned",
    ];

    /// `mesh.fx` blocks whose pixel shader isn't ported, so the table
    /// names another on purpose: (look, technique, fidelity, the game's).
    const NOT_PORTED: &[(Look, &str, u8, &str)] = &[
        // The base game's CZAR at High: drawn with its Medium's `AeonPS`.
        (Look::Classic, "AeonCZAR", 2, "AeonCZARPS"),
        (Look::Loud, "AeonCZAR", 2, "AeonCZARPS"),
    ];

    /// Every block of the games' own `mesh.fx` for a technique the unit
    /// pass draws names the pixel shader the table gives.
    #[test]
    fn matches_the_mounted_mesh_fx() {
        let Some(sources) = super::super::look::tests::real_mesh_fx("the games' mesh.fx") else {
            return;
        };
        let mut wrong = Vec::new();
        for (look, path, bytes) in sources {
            assert_eq!(Look::of_mesh_fx(&bytes), look, "{path}");
            let source = String::from_utf8_lossy(&bytes);
            let mut checked = 0;
            for block in blocks(&source) {
                if !CHECKED.contains(&block.technique.as_str()) {
                    continue;
                }
                let technique = Shading::from_shader(&block.technique);
                for fidelity in block.fidelity.map_or(0..3, |f| f..f + 1) {
                    if NOT_PORTED.contains(&(look, block.technique.as_str(), fidelity, block.shader.as_str())) {
                        continue;
                    }
                    checked += 1;
                    let table = pixel_shader(look, fidelity, technique);
                    if ours(&block.shader, &block.args) != Some(table) {
                        wrong.push(format!("{look:?} {} at fidelity {fidelity}: mesh.fx binds {}({}), the table {table:?}", block.technique, block.shader, block.args.join(", ")));
                    }
                    // Its environment cube (`<water>` isn't bound).
                    let cube = match block.environment.as_deref() {
                        None => Some(Env::Default),
                        Some("<aeon>") => Some(Env::Aeon),
                        Some("<seraphim>") => Some(Env::Seraphim),
                        Some(_) => None,
                    };
                    let ours = environment(look, fidelity, technique);
                    if cube.is_some_and(|c| c != ours) {
                        wrong.push(format!("{look:?} {} at fidelity {fidelity}: mesh.fx names the cube {:?}, the table {ours:?}", block.technique, block.environment));
                    }
                }
            }
            assert!(checked > 60, "{path}: only {checked} technique blocks checked");
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Techniques whose shadow differs from the games' `mesh.fx`, left as
    /// they are for now: ours cast one for map clutter (grass, kelp), the
    /// interface's arrow and a wreck at Low Fidelity, and none for
    /// `NormalMappedGlow` (projectiles; the real game's bomb does cast one,
    /// `dev/probes` probe_gfx_aeonbuild).
    const SHADOW_DIFFERS: &[(&str, Option<u8>)] = &[
        ("Clutter", None),
        ("UnderwaterClutter", None),
        ("UndulatingClutter", None),
        ("UnderwaterUndulatingClutter", None),
        ("NormalMappedAlphaNoShadow", None),
        ("NormalMappedGlow", None),
        ("Wreckage", Some(0)),
    ];

    /// Every technique we know casts a sun shadow where the games' own
    /// `mesh.fx` has it cast one, units being built included (#322).
    #[test]
    fn shadows_match_the_mounted_mesh_fx() {
        use crate::engine::api::mesh::{BuildShader, casts_shadow};
        let Some(sources) = super::super::look::tests::real_mesh_fx("the games' mesh.fx") else {
            return;
        };
        let mut wrong = Vec::new();
        for (look, path, bytes) in sources {
            let mut checked = 0;
            for block in blocks(&String::from_utf8_lossy(&bytes)) {
                let Some(shading) = Shading::known(&block.technique) else { continue };
                checked += 1;
                let ours = casts_shadow(shading, BuildShader::from_shader(&block.technique));
                let known = SHADOW_DIFFERS.iter().any(|(t, f)| *t == block.technique && (f.is_none() || *f == block.fidelity));
                if (ours != block.shadow) != known {
                    wrong.push(format!("{look:?} {} at fidelity {:?}: mesh.fx {}, ours {}", block.technique, block.fidelity, block.shadow, ours));
                }
            }
            assert!(checked > 60, "{path}: only {checked} technique blocks checked");
        }
        assert!(wrong.is_empty(), "casts a shadow? (one that now agrees leaves SHADOW_DIFFERS)\n{}", wrong.join("\n"));
    }
}
