//! The one full-screen pass: what a bloodstream does to the picture itself,
//! rather than to where the camera points. Local camera only — it is a
//! component on `PlayerCamera`, which only the local peer ever has.

use bevy::asset::embedded_asset;
use bevy::core_pipeline::fullscreen_material::{FullscreenMaterial, FullscreenMaterialPlugin};
use bevy::prelude::*;
use bevy::render::extract_component::ExtractComponent;
use bevy::render::render_resource::ShaderType;
use bevy::render::view::ColorGrading;
use bevy::shader::ShaderRef;
use chem_sim::{Bloodstream as ChemBloodstream, StatusKind};

pub(super) fn register(app: &mut App) {
    embedded_asset!(app, "screen_warp.wgsl");
    app.add_plugins(FullscreenMaterialPlugin::<ScreenWarp>::default());
}

/// All zero is an exact passthrough, which is also the `Default`.
#[derive(Component, ExtractComponent, Clone, Copy, ShaderType, Default, Debug, PartialEq)]
pub(super) struct ScreenWarp {
    time: f32,
    warp: f32,
    chroma: f32,
    ghost: f32,
    blur: f32,
}

impl FullscreenMaterial for ScreenWarp {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Path("embedded://chemgame/fx/screen_warp.wgsl".into())
    }
}

/// Which status drives which distortion. `distortion` is the comfort dial
/// (`Settings::screen_distortion`) and scales all of it.
pub(super) fn screen_warp_for(blood: &ChemBloodstream, distortion: f32, t: f32) -> ScreenWarp {
    let level = |kind: StatusKind, cap: f32| blood.status(kind).intensity.clamp(0.0, cap);
    let hallucinating = level(StatusKind::Hallucinating, 3.0);
    let drunk = level(StatusKind::Drunk, 3.0);
    let blurred = level(StatusKind::Blurred, 3.0);
    let concussed = level(StatusKind::Concussed, 2.0);
    let scale = distortion.clamp(0.0, 1.0);
    ScreenWarp {
        time: t,
        warp: hallucinating * 0.6 * scale,
        chroma: hallucinating * 0.3 * scale,
        ghost: (drunk * 0.4 + concussed * 0.35) * scale,
        blur: (blurred * 0.7 + concussed * 0.4) * scale,
    }
}

/// Hallucinations slowly rotate the colour of everything and turn the
/// saturation up. Colour, not motion, so the comfort dial leaves it alone.
pub(super) fn grade_for(blood: &ChemBloodstream, t: f32, grading: &mut ColorGrading) {
    let hallucinating = blood
        .status(StatusKind::Hallucinating)
        .intensity
        .clamp(0.0, 3.0);
    // At most about ±10° and +15% saturation at mindbreaker strength: a
    // tint that keeps creeping, not a colour wheel.
    grading.global.hue = (t * 0.35).sin() * 0.06 * hallucinating;
    grading.global.post_saturation = 1.0 + 0.05 * hallucinating;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_passthrough(warp: ScreenWarp) -> bool {
        warp.warp == 0.0 && warp.chroma == 0.0 && warp.ghost == 0.0 && warp.blur == 0.0
    }

    #[test]
    fn a_clean_bloodstream_leaves_the_picture_alone() {
        assert!(is_passthrough(screen_warp_for(
            &ChemBloodstream::default(),
            1.0,
            3.0
        )));
        let mut grading = ColorGrading::default();
        grade_for(&ChemBloodstream::default(), 3.0, &mut grading);
        assert_eq!(grading.global.hue, 0.0);
        assert_eq!(grading.global.post_saturation, 1.0);
    }

    #[test]
    fn each_status_moves_its_own_distortion_and_the_dial_stills_all_of_it() {
        let mut blood = ChemBloodstream::default();
        for kind in [
            StatusKind::Hallucinating,
            StatusKind::Drunk,
            StatusKind::Blurred,
            StatusKind::Concussed,
        ] {
            blood.add_status(kind, 10.0, 1.0);
        }
        let full = screen_warp_for(&blood, 1.0, 2.0);
        assert!(full.warp > 0.0 && full.chroma > 0.0 && full.ghost > 0.0 && full.blur > 0.0);
        assert!(is_passthrough(screen_warp_for(&blood, 0.0, 2.0)));
    }
}
