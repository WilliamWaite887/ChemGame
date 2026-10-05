//! Disposable real-map rendering of the production Blob presentation.
//! --solo --asset-tour target/blob-review --blob-tour
use super::*;
use crate::{session::SessionKind, AppState};

#[derive(Resource, Default)]
pub(crate) struct BlobReview {
    pub ready: bool,
    death_age: Option<f32>,
    /// Time toward re-sending the staged reaction, so it stays mid-motion.
    replay: f32,
}

pub(super) fn register(app: &mut App) {
    if crate::capture::asset_tour::output_directory().is_none()
        || !std::env::args().any(|arg| arg == "--blob-tour")
    {
        return;
    }
    app.init_resource::<BlobReview>().add_systems(
        Update,
        (
            seed,
            dress_sites,
            receive_reactions,
            animate_sites,
            animate_trace_pieces,
            animate_rupture_marks,
            animate_sear_marks,
            animate_warning_cue,
        )
            .chain()
            .run_if(in_state(AppState::Playing))
            .run_if(resource_exists::<MapReady>)
            .run_if(resource_exists::<BlobReview>)
            .run_if(|kind: Res<SessionKind>| *kind == SessionKind::Trailer),
    );
}

#[allow(clippy::too_many_arguments)]
fn seed(
    mut commands: Commands,
    spots: Res<CrisisSpots>,
    mut review: ResMut<BlobReview>,
    tour: Res<crate::capture::asset_tour::AssetTour>,
    time: Res<Time>,
    mut sites: Query<(Entity, &mut BlobSite)>,
    mut motions: Query<(&ChildOf, &mut BlobVisualMotion)>,
    mut reactions: Option<ResMut<Messages<BlobReaction>>>,
) {
    if review.ready {
        let Some(&(view, eye, aim)) = VIEWS.get(tour.shot) else {
            return;
        };
        review.replay += time.delta_secs();
        let replay = review.replay >= 0.45;
        if replay {
            review.replay = 0.0;
        }
        let dying = matches!(view, "blob-fade-early" | "blob-fade-late" | "blob-cleared");
        let age = if dying {
            let age = review.death_age.get_or_insert(0.0);
            *age += time.delta_secs();
            *age
        } else {
            0.0
        };
        let toward = (Vec3::from(aim) - Vec3::from(eye)).normalize_or_zero();
        for (entity, mut site) in &mut sites {
            let core = site.role == SiteRole::Core;
            let mut wanted = BlobSite {
                spread: if tour.shot == 0 { 0 } else { 3 },
                rupture: 0,
                warning: false,
                burn: 0,
                phase: 0,
                seared: 0,
                stage: BlobVisualStage::Active,
                ..*site
            };
            let mut kick = None;
            match view {
                _ if dying => {
                    wanted.stage = if core || age >= 8.0 {
                        BlobVisualStage::Spent
                    } else {
                        BlobVisualStage::Withering
                    };
                    wanted.phase = ((age / 8.0).min(1.0) * f32::from(GROWN)) as u8;
                }
                "blob-wounded-core" if core => wanted.rupture = 1,
                "blob-open-sheath" if site.role != SiteRole::Surface => {
                    wanted.stage = BlobVisualStage::Open;
                }
                "blob-recovering" if site.role != SiteRole::Surface => {
                    wanted.stage = BlobVisualStage::Recovering;
                    wanted.phase = GROWN / 2;
                }
                "blob-protected-punch" if core => {
                    kick = Some(BlobReactionKind::ProtectedPunch);
                }
                "blob-exposed-punch" if core => {
                    wanted.stage = BlobVisualStage::Open;
                    wanted.rupture = 1;
                    kick = Some(BlobReactionKind::ExposedPunch);
                }
                "blob-corroded" if core => {
                    wanted.stage = BlobVisualStage::Open;
                    wanted.seared = 6;
                    kick = Some(BlobReactionKind::Corroded);
                }
                "blob-collapse" if core => wanted.stage = BlobVisualStage::Spent,
                _ if view.ends_with("-burning") && core => {
                    wanted.stage = BlobVisualStage::Open;
                    wanted.burn = 4;
                    wanted.seared = 4;
                }
                _ if view.ends_with("-warning") && core => wanted.warning = true,
                _ => {}
            }
            if *site != wanted {
                *site = wanted;
            }
            if let (true, Some(kind), Some(reactions)) = (replay, kick, reactions.as_mut()) {
                reactions.write(BlobReaction {
                    target: entity,
                    kind,
                    direction: toward,
                    strength: 1.0,
                });
            }
            // Hold the collapse mid-slump for the shot.
            if view == "blob-collapse" && core {
                for (parent, mut motion) in &mut motions {
                    if parent.parent() == entity {
                        motion.age = COLLAPSE_SECONDS * 0.4;
                        motion.dying_from = 1.0;
                    }
                }
            }
        }
        return;
    }
    let script: BlobScript =
        ron::from_str(include_str!("../../assets/data/station.blob.ron")).unwrap();
    if script
        .sites
        .iter()
        .any(|site| spots.get(&site.spot).is_none())
    {
        return;
    }
    for (index, site) in script.sites.iter().enumerate() {
        commands.spawn((
            BlobSite {
                campaign: 0,
                index: index as u8,
                parent: script.parent_index(index).map(|parent| parent as u8),
                role: site.role,
                mount: site.mount,
                stage: BlobVisualStage::Active,
                rupture: 0,
                warning: false,
                spread: 0,
                grown: GROWN,
                burn: 0,
                phase: 0,
                seared: 0,
            },
            site.placed(spots.get(&site.spot).unwrap().translation),
            Visibility::default(),
            crate::until_we_leave_the_lab(),
        ));
    }
    review.ready = true;
}

/// The lower-tunnel spawn, from the view every earlier review used.
const TUNNEL_EYE: [f32; 3] = [-39.0, -1.95, 7.2];
const TUNNEL_AIM: [f32; 3] = [-40.3, -2.9, 3.5];

pub(crate) const VIEWS: &[(&str, [f32; 3], [f32; 3])] = &[
    ("blob-young-area", TUNNEL_EYE, TUNNEL_AIM),
    ("blob-established-area", TUNNEL_EYE, TUNNEL_AIM),
    ("blob-wounded-core", TUNNEL_EYE, TUNNEL_AIM),
    ("blob-stairs", [-40.1, -1.95, 1.0], [-40.1, -1.6, -5.75]),
    (
        "blob-wall-ceiling",
        [-40.1, 1.65, -10.5],
        [-46.25, 2.6, -11.0],
    ),
    (
        "blob-medical-door",
        [-30.3, 1.65, -10.5],
        [-27.1, 0.1, -8.2],
    ),
    ("blob-open-sheath", TUNNEL_EYE, TUNNEL_AIM),
    ("blob-recovering", TUNNEL_EYE, TUNNEL_AIM),
    ("blob-protected-punch", TUNNEL_EYE, TUNNEL_AIM),
    ("blob-exposed-punch", TUNNEL_EYE, TUNNEL_AIM),
    ("blob-corroded", TUNNEL_EYE, TUNNEL_AIM),
    ("blob-tunnel-burning", TUNNEL_EYE, TUNNEL_AIM),
    ("blob-tunnel-warning", TUNNEL_EYE, TUNNEL_AIM),
    ("blob-collapse", TUNNEL_EYE, TUNNEL_AIM),
    // The other three spawns, looking back at each core from the corridor
    // its feeding branch leaves by.
    ("blob-b-warning", [-78.0, 1.65, -10.5], [-75.0, 0.4, -10.5]),
    ("blob-b-burning", [-78.0, 1.65, -10.5], [-75.0, 0.4, -10.5]),
    ("blob-c-warning", [15.0, 1.65, 32.0], [15.0, 0.4, 35.0]),
    ("blob-c-burning", [15.0, 1.65, 32.0], [15.0, 0.4, 35.0]),
    ("blob-d-warning", [-111.0, 1.65, 27.0], [-111.0, 0.4, 30.0]),
    ("blob-d-burning", [-111.0, 1.65, 27.0], [-111.0, 0.4, 30.0]),
    ("blob-fade-early", [-40.1, -1.95, 8.0], [-40.1, -3.35, 0.5]),
    ("blob-fade-late", [-40.1, -1.95, 8.0], [-40.1, -3.35, 0.5]),
    ("blob-cleared", [-40.1, -1.95, 8.0], [-40.1, -3.35, 0.5]),
];
