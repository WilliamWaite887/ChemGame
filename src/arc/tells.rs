//! What the station itself does when something is at work in it.
//!
//! No line of text, only a place to look, never what to do there:
//! - the lights near a fixture the rogue AI holds stutter;
//! - the lights over the Blob's growth sag, and the growth breathes out a
//!   faint stale haze that drifts down the corridors and clogs the scrubbers
//!   it reaches;
//! - a room the Cult has marked burns low like candle-light, a rite makes its
//!   lights gutter, its shrines and offerings let out a thin red incense, and
//!   its wards whisper.
//!
//! The lights and whispers are presentation, run on every peer from
//! replicated state (`AiDevice`, `BlobSite`, `RitualAnchor`, `CultResidue`,
//! `RitualPresentation`). The haze is real smoke, released by the host.

use bevy::audio::Volume;
use bevy::prelude::*;

use crate::blob::{BlobSite, BlobVisualStage, SiteRole};
use crate::cult::aftermath::CultResidue;
use crate::cult::presentation::{RitualPhase, RitualPresentation};
use crate::cult::{CultVisual, CultVisualId, RitualAnchor};
use crate::lab::LabLight;
use crate::rogue_ai::AiDevice;

// ponytail: flat constants; tune from a playtest.
/// How far from a fixture the AI holds its lights stutter, metres.
const FLICKER_METRES: f32 = 7.0;
/// Chance per beat that a light by a rogue fixture drops out. A drifting one
/// (still pretending to be fine) does it a quarter as often.
const DROPOUT_CHANCE: f32 = 0.12;
const DRIFT_SHARE: f32 = 0.25;
/// Beats per second of the flicker, and what a dropped-out light keeps.
const FLICKER_BEATS: f32 = 12.0;
const DROPOUT_LEVEL: f32 = 0.15;
/// How far from living growth the lights sag, metres, and to what.
const SAG_METRES: f32 = 5.0;
const SAG_LEVEL: f32 = 0.45;
/// How far from a live Cult mark a room burns like candle-light, how low, and
/// in what colour (red alert pulls from it, not from the room's own tint).
const CANDLE_METRES: f32 = 5.0;
const CANDLE_LEVEL: f32 = 0.7;
const CANDLE_TINT: Color = Color::srgb(1.0, 0.58, 0.32);
/// How far a rite's guttering reaches from the altar, and how low it dips.
const RITE_METRES: f32 = 9.0;
const GUTTER_LOW: f32 = 0.35;
/// How quickly a light settles on what it should be, per second.
const SETTLE_RATE: f32 = 3.0;

/// Seconds between each mass of growth breathing out, and the haze it lets out.
const HAZE_EVERY: f32 = 45.0;
const HAZE_UNITS: f32 = 4.0;
const HAZE_SECONDS: f32 = 25.0;
const HAZE_FOOTPRINT: f32 = 1.2;
/// The Blob's haze: a sickly, stale yellow-brown.
const BLOB_HAZE: [f32; 3] = [0.55, 0.50, 0.22];
/// The Cult's incense: from its marks every minute, from the altar every few
/// seconds while a rite gathers, and thick through the finale.
const INCENSE_EVERY: f32 = 60.0;
const RITE_INCENSE_EVERY: f32 = 15.0;
const FINALE_INCENSE_EVERY: f32 = 6.0;
const INCENSE: [f32; 3] = [0.50, 0.14, 0.16];
/// A ward's whisper: a quiet loop on the ward itself.
/// ponytail: placeholder sound (the rite chant, very low); a real whisper
/// loop is one path change.
const WHISPER: &str = "sounds/cult/rite_ambience.ogg";
const WHISPER_GAIN: f32 = 0.05;

pub(super) fn register(app: &mut App) {
    app.add_systems(
        Update,
        (
            (disturb_lights, whisper_at_wards),
            (breathe_haze, burn_incense)
                .run_if(crate::net::is_authority)
                .run_if(crate::session::career_session),
        )
            .run_if(in_state(crate::AppState::Playing)),
    );
}

/// The station's decks: the main floor, and the maintenance tunnels under it.
fn deck(y: f32) -> u8 {
    u8::from(y < -0.2)
}

fn near(a: Vec3, b: Vec3, metres: f32) -> bool {
    deck(a.y) == deck(b.y) && a.xz().distance(b.xz()) <= metres
}

fn living(site: &BlobSite) -> bool {
    !matches!(
        site.stage,
        BlobVisualStage::Dormant | BlobVisualStage::Withering | BlobVisualStage::Spent
    )
}

/// What is going on around one light.
#[derive(Clone, Copy, Default)]
struct Around {
    /// 1 by a fixture the AI holds, [`DRIFT_SHARE`] by a drifting one.
    flicker: f32,
    /// Over living Blob growth.
    sagging: bool,
    /// By a live Cult mark.
    candle: bool,
    /// In reach of the altar while a rite or the finale runs.
    gutter: bool,
}

/// A light's brightness, as a share of its own, and whether it should snap
/// there (a stutter) rather than ease.
fn level(light: Entity, seconds: f32, beat: u64, around: Around) -> (f32, bool) {
    let mut share = 1.0;
    if around.sagging {
        share *= SAG_LEVEL;
    }
    if around.candle {
        share *= CANDLE_LEVEL;
    }
    // Per-light rolls, the same on every peer.
    let seed = light.to_bits().wrapping_mul(0x9E37_79B9_7F4A_7C15);
    if around.gutter {
        // Two slow waves out of step: a flame leaning and recovering, never
        // the sharp stutter of a fixture the AI holds.
        let phase = (seed >> 40) as f32 / (1u64 << 24) as f32 * std::f32::consts::TAU;
        let lean = (0.5 + 0.5 * (seconds * 1.9 + phase).sin())
            * (0.6 + 0.4 * (seconds * 0.7 + phase * 2.3).sin());
        share *= GUTTER_LOW + (1.0 - GUTTER_LOW) * lean;
    }
    let roll =
        ((seed ^ beat).wrapping_mul(0xBF58_476D_1CE4_E5B9) >> 40) as f32 / (1u64 << 24) as f32;
    if roll < DROPOUT_CHANCE * around.flicker {
        (share * DROPOUT_LEVEL, true)
    } else {
        (share, false)
    }
}

#[allow(clippy::type_complexity)]
fn disturb_lights(
    time: Res<Time>,
    devices: Query<(&AiDevice, &Transform)>,
    sites: Query<(&BlobSite, &Transform)>,
    wards: Query<&Transform, With<RitualAnchor>>,
    residue: Query<(&CultResidue, &Transform)>,
    rites: Query<&Transform, With<RitualPresentation>>,
    mut lights: Query<(Entity, &mut LabLight, &GlobalTransform, &mut PointLight)>,
) {
    let seconds = time.elapsed_secs();
    let beat = (time.elapsed_secs_f64() * f64::from(FLICKER_BEATS)) as u64;
    let rate = (time.delta_secs() * SETTLE_RATE).clamp(0.0, 1.0);
    for (entity, mut light, at, mut point) in &mut lights {
        let at = at.translation();
        let around = Around {
            flicker: devices
                .iter()
                .filter(|(device, spot)| {
                    !device.isolated
                        && !device.offline
                        && near(at, spot.translation, FLICKER_METRES)
                })
                .map(|(device, _)| {
                    if device.rogue {
                        1.0
                    } else if device.glitch {
                        DRIFT_SHARE
                    } else {
                        0.0
                    }
                })
                .fold(0.0, f32::max),
            sagging: sites
                .iter()
                .any(|(site, spot)| living(site) && near(at, spot.translation, SAG_METRES)),
            candle: wards
                .iter()
                .any(|spot| near(at, spot.translation, CANDLE_METRES))
                || residue
                    .iter()
                    .any(|(mark, spot)| !mark.spent && near(at, spot.translation, CANDLE_METRES)),
            gutter: rites
                .iter()
                .any(|spot| near(at, spot.translation, RITE_METRES)),
        };
        let tint = (around.candle || around.gutter).then_some(CANDLE_TINT);
        if light.tint != tint {
            light.tint = tint;
        }
        let (share, snap) = level(entity, seconds, beat, around);
        let target = light.base_intensity * share;
        // A dropout snaps, so it reads as a stutter; everything else eases,
        // and lands exactly so a settled light is never marked changed.
        let eased = point.intensity + (target - point.intensity) * rate;
        let next = if snap || (eased - target).abs() <= light.base_intensity * 0.002 {
            target
        } else {
            eased
        };
        if point.intensity != next {
            point.intensity = next;
        }
    }
}

/// Chemistry-free smoke, there to be seen. Nobody is blamed for it.
fn release_haze(commands: &mut Commands, at: Vec3, units: f32, tint: [f32; 3]) {
    if let Some(haze) = crate::hazards::spawn_smoke(
        commands,
        crate::hazards::SmokeKind::Haze {
            units,
            seconds: HAZE_SECONDS,
            tint,
        },
        HAZE_FOOTPRINT,
        chem_sim::Solution::unbounded(),
        None,
        at,
    ) {
        commands.entity(haze).insert(crate::hazards::Accidental);
    }
}

/// Every mass of growth (not its thin surface paint) breathes out a little
/// haze now and then.
fn breathe_haze(
    mut commands: Commands,
    time: Res<Time>,
    mut clock: Local<f32>,
    sites: Query<(&BlobSite, &Transform)>,
) {
    *clock -= time.delta_secs();
    if *clock > 0.0 {
        return;
    }
    *clock = HAZE_EVERY;
    for (site, at) in &sites {
        if site.role != SiteRole::Surface && living(site) {
            release_haze(&mut commands, at.translation, HAZE_UNITS, BLOB_HAZE);
        }
    }
}

/// What the Cult burns: offerings, candles and shrines, not its chalk.
fn smoulders(visual: CultVisualId) -> bool {
    matches!(
        visual,
        CultVisualId::BleedingOfferingBowl
            | CultVisualId::AirlessCandle
            | CultVisualId::ScorchedInvocation
            | CultVisualId::WaxShrine
            | CultVisualId::OfferingCache
    )
}

/// Incense off the Cult's live marks every minute, and off the altar while a
/// rite gathers or the finale burns.
#[allow(clippy::type_complexity)]
fn burn_incense(
    mut commands: Commands,
    time: Res<Time>,
    mut clocks: Local<(f32, f32)>,
    wards: Query<(&CultVisual, &Transform), With<RitualAnchor>>,
    residue: Query<(&CultVisual, &CultResidue, &Transform)>,
    rites: Query<(&RitualPresentation, &Transform)>,
) {
    let dt = time.delta_secs();
    let (marks, altar) = &mut *clocks;
    *marks -= dt;
    if *marks <= 0.0 {
        *marks = INCENSE_EVERY;
        let lit: Vec<Vec3> = wards
            .iter()
            .filter(|(visual, _)| smoulders(visual.0))
            .map(|(_, at)| at.translation)
            .chain(
                residue
                    .iter()
                    .filter(|(visual, mark, _)| !mark.spent && smoulders(visual.0))
                    .map(|(.., at)| at.translation),
            )
            .collect();
        for at in lit {
            release_haze(&mut commands, at, HAZE_UNITS, INCENSE);
        }
    }
    let Some((rite, at)) = rites.iter().next() else {
        *altar = 0.0;
        return;
    };
    *altar -= dt;
    if *altar <= 0.0 {
        let finale = rite.phase == RitualPhase::Finale;
        *altar = if finale {
            FINALE_INCENSE_EVERY
        } else {
            RITE_INCENSE_EVERY
        };
        let units = if finale { HAZE_UNITS * 2.0 } else { HAZE_UNITS };
        release_haze(&mut commands, at.translation, units, INCENSE);
    }
}

/// Marks a ward already given its whisper.
#[derive(Component)]
struct Whispers;

/// A live ward whispers. The loop is the ward's child, so it stops the moment
/// the ward is cleared and its entity goes.
fn whisper_at_wards(
    mut commands: Commands,
    assets: Option<Res<AssetServer>>,
    mut sound: Local<Option<Handle<AudioSource>>>,
    wards: Query<Entity, (With<RitualAnchor>, Without<Whispers>)>,
) {
    let Some(assets) = assets else {
        return;
    };
    for ward in &wards {
        let whisper = sound.get_or_insert_with(|| assets.load(WHISPER)).clone();
        commands.entity(ward).insert(Whispers);
        commands.spawn((
            ChildOf(ward),
            AudioPlayer::new(whisper),
            PlaybackSettings::LOOP
                .with_volume(Volume::Linear(WHISPER_GAIN))
                .with_spatial(true),
            Transform::default(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light(app: &mut App, at: Vec3) -> Entity {
        app.world_mut()
            .spawn((
                LabLight {
                    base_color: Color::WHITE,
                    base_intensity: 1000.0,
                    tint: None,
                },
                PointLight {
                    intensity: 1000.0,
                    ..default()
                },
                GlobalTransform::from_translation(at),
            ))
            .id()
    }

    fn run(app: &mut App, seconds: f32) {
        for _ in 0..(seconds / 0.05) as usize {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(50));
            app.update();
        }
    }

    fn hazes(app: &mut App) -> usize {
        app.world_mut()
            .query::<&crate::hazards::SmokeCloud>()
            .iter(app.world())
            .count()
    }

    /// Falsified by a flicker that never drops out, always does, or differs
    /// between two peers rolling the same light on the same beat.
    #[test]
    fn a_held_fixture_makes_its_lights_stutter_and_growth_makes_them_sag() {
        let light = Entity::from_raw_u32(42).unwrap();
        let beats = || 0..2_000u64;
        let held = Around {
            flicker: 1.0,
            ..default()
        };
        let sagging = Around {
            sagging: true,
            ..default()
        };
        let dropouts = beats()
            .filter(|&beat| level(light, 0.0, beat, held).1)
            .count();
        let rate = dropouts as f32 / 2_000.0;
        assert!(
            (DROPOUT_CHANCE * 0.5..DROPOUT_CHANCE * 1.5).contains(&rate),
            "dropout rate {rate}"
        );
        assert!(beats().all(|beat| level(light, 0.0, beat, Around::default()) == (1.0, false)));
        assert!(beats().all(|beat| level(light, 0.0, beat, sagging) == (SAG_LEVEL, false)));
        assert_eq!(level(light, 0.0, 7, held), level(light, 0.0, 7, held));
    }

    /// Falsified by growth that never breathes, a surface paint that does, or
    /// a query conflict that would only show on the first launch.
    #[test]
    fn living_growth_breathes_haze_and_its_lights_sag() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .add_systems(Update, (disturb_lights, breathe_haze));
        let site = |role, stage| BlobSite {
            campaign: 1,
            index: 0,
            parent: None,
            role,
            mount: crate::blob::SiteMount::Floor,
            stage,
            rupture: 0,
            warning: false,
            spread: 0,
            grown: 0,
            burn: 0,
            phase: 0,
            seared: 0,
        };
        app.world_mut().spawn((
            site(SiteRole::Core, BlobVisualStage::Active),
            Transform::from_xyz(0.0, 0.0, 0.0),
        ));
        app.world_mut().spawn((
            site(SiteRole::Surface, BlobVisualStage::Active),
            Transform::from_xyz(1.0, 0.0, 0.0),
        ));
        let light = light(&mut app, Vec3::new(2.0, 2.8, 0.0));
        run(&mut app, 10.0);
        assert_eq!(
            hazes(&mut app),
            1,
            "the mass breathed out once; its paint never does"
        );
        let intensity = app.world().get::<PointLight>(light).unwrap().intensity;
        assert_eq!(intensity, 1000.0 * SAG_LEVEL);
        assert_eq!(app.world().get::<LabLight>(light).unwrap().tint, None);
    }

    /// Falsified by a Cult room that keeps its own light, a rite that does not
    /// gutter it, chalk that smokes, or a spent mark that still burns.
    #[test]
    fn a_marked_room_burns_like_candles_and_a_rite_gutters_it_in_incense() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .add_systems(Update, (disturb_lights, burn_incense));
        let mark = |visual, spent| {
            (
                CultVisual(visual),
                CultResidue {
                    spot: "cult.scar.test".into(),
                    owner: crate::arc::CampaignId(1),
                    spent,
                },
            )
        };
        app.world_mut().spawn((
            mark(CultVisualId::WaxShrine, false),
            Transform::from_xyz(0.0, 0.0, 0.0),
        ));
        app.world_mut().spawn((
            mark(CultVisualId::PilgrimMarks, false),
            Transform::from_xyz(0.0, 0.0, 1.0),
        ));
        app.world_mut().spawn((
            mark(CultVisualId::OfferingCache, true),
            Transform::from_xyz(30.0, 0.0, 0.0),
        ));
        let candlelit = light(&mut app, Vec3::new(2.0, 2.8, 0.0));
        let untouched = light(&mut app, Vec3::new(30.0, 2.8, 0.0));
        run(&mut app, 10.0);
        assert_eq!(hazes(&mut app), 1, "only the live shrine smokes");
        let tint = |app: &App, light| app.world().get::<LabLight>(light).unwrap().tint;
        assert_eq!(tint(&app, candlelit), Some(CANDLE_TINT));
        assert_eq!(tint(&app, untouched), None, "a spent mark is cold");
        let intensity = |app: &App, light| app.world().get::<PointLight>(light).unwrap().intensity;
        assert_eq!(intensity(&app, candlelit), 1000.0 * CANDLE_LEVEL);
        assert_eq!(intensity(&app, untouched), 1000.0);

        app.world_mut().spawn((
            RitualPresentation {
                campaign: crate::arc::CampaignId(1),
                phase: RitualPhase::Gathering,
                seconds_left: 60,
                treated: chem_sim::Units::ZERO,
                needed: chem_sim::Units::ZERO,
            },
            Transform::from_xyz(1.0, 0.0, 0.0),
        ));
        let mut seen = Vec::new();
        for _ in 0..100 {
            run(&mut app, 0.1);
            seen.push(intensity(&app, candlelit));
        }
        let (low, high) = seen
            .iter()
            .fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
        assert!(high - low > 150.0, "a rite gutters the room: {low}..{high}");
        assert!(low >= 1000.0 * CANDLE_LEVEL * GUTTER_LOW * 0.99);
        assert!(
            hazes(&mut app) >= 2,
            "the altar smokes while the rite gathers"
        );
    }

    #[test]
    fn the_tunnels_do_not_reach_the_lights_above_them() {
        let ceiling = Vec3::new(0.0, 2.8, 0.0);
        let tunnel_floor = Vec3::new(0.0, -3.6, 0.0);
        assert!(!near(ceiling, tunnel_floor, 10.0));
        assert!(near(ceiling, Vec3::new(3.0, 0.0, 0.0), 5.0));
        assert!(near(Vec3::new(0.0, -0.8, 0.0), tunnel_floor, 5.0));
    }
}
