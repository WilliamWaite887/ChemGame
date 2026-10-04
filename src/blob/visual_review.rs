//! Disposable real-map rendering of the production Blob presentation.
//! --solo --asset-tour target/blob-review --blob-tour
use super::*;
use crate::{session::SessionKind, AppState};

#[derive(Resource, Default)]
pub(crate) struct BlobReview {
    pub ready: bool,
    death_age: Option<f32>,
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
            animate_sites,
            animate_trace_pieces,
            animate_rupture_marks,
        )
            .chain()
            .run_if(in_state(AppState::Playing))
            .run_if(resource_exists::<MapReady>)
            .run_if(resource_exists::<BlobReview>)
            .run_if(|kind: Res<SessionKind>| *kind == SessionKind::Trailer),
    );
}

fn seed(
    mut commands: Commands,
    spots: Res<CrisisSpots>,
    mut review: ResMut<BlobReview>,
    tour: Res<crate::capture::asset_tour::AssetTour>,
    time: Res<Time>,
    mut sites: Query<&mut BlobSite>,
) {
    if review.ready {
        for mut site in &mut sites {
            site.spread = if tour.shot == 0 { 0 } else { 3 };
            site.rupture = if tour.shot == 2 && site.role == SiteRole::Core {
                1
            } else {
                0
            };
        }
        if tour.shot >= 6 {
            let age = review.death_age.get_or_insert(0.0);
            *age += time.delta_secs();
            for mut site in &mut sites {
                site.stage = if site.role == SiteRole::Core || *age >= 8.0 {
                    BlobVisualStage::Spent
                } else {
                    BlobVisualStage::Withering
                };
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
            },
            site.placed(spots.get(&site.spot).unwrap().translation),
            Visibility::default(),
            crate::until_we_leave_the_lab(),
        ));
    }
    review.ready = true;
}

pub(crate) const VIEWS: &[(&str, [f32; 3], [f32; 3])] = &[
    ("blob-young-area", [-39.0, -1.95, 7.2], [-40.3, -2.9, 3.5]),
    (
        "blob-established-area",
        [-39.0, -1.95, 7.2],
        [-40.3, -2.9, 3.5],
    ),
    ("blob-wounded-core", [-39.0, -1.95, 7.2], [-40.3, -2.9, 3.5]),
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
    ("blob-fade-early", [-40.1, -1.95, 8.0], [-40.1, -3.35, 0.5]),
    ("blob-fade-late", [-40.1, -1.95, 8.0], [-40.1, -3.35, 0.5]),
    ("blob-cleared", [-40.1, -1.95, 8.0], [-40.1, -3.35, 0.5]),
];
