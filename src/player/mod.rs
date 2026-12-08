//! Chemists: spawning, identity and the first-person controller.
//!
//! Authority sits with the server. Clients send [`MoveInput`]; the server moves
//! the body and replicates the result. Looking around is deliberately *not*
//! routed through the server — the camera is a separate entity driven by local
//! yaw and pitch, so turning your head never waits on a round trip. Only
//! walking does, which is the tolerable half of the trade.

use bevy::anti_alias::fxaa::Fxaa;
use bevy::ecs::entity::MapEntities;
use bevy::gltf::GltfAssetLabel;
use bevy::input::mouse::MouseMotion;
use bevy::pbr::{ScreenSpaceAmbientOcclusion, ScreenSpaceAmbientOcclusionQualityLevel};
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions};
use bevy_replicon::prelude::*;
use serde::{Deserialize, Serialize};
use std::time::Duration;

use crate::body::{Bloodstream, Body};
use crate::character_animation::{
    character_animation_speed, load_character_graph, symptom_start_time, AnimationContext,
    CharacterAnimation, CharacterNodes, PresentedSymptom, ReactionSelection,
};
use crate::chem_data::ChemDb;
use crate::crew::appearance::{self, CrewSpecies, CultOutfit};
use crate::crew::CrewAppearance;
use crate::interaction::{Focus, InteractionMode};
use crate::lab::{self, Solid};
use crate::net::{is_authority, AccountId, ConnectedAccount, LocalAccount};
use crate::AppState;

mod collapse;
pub(crate) mod viewmodel;

pub const EYE_HEIGHT: f32 = 1.7;

const PLAYER_RADIUS: f32 = 0.35;
/// Unhurried, unmedicated walking pace.
const WALK_SPEED: f32 = 4.2;
/// How much faster sprinting is.
///
/// Deliberately modest. The lab is five rooms you can cross in a few seconds,
/// so this is about not resenting the walk back from the reaction bay, not
/// about outrunning anything — and the one thing worth outrunning, the
/// showdown's assailant, is tuned against the *walk* speed
/// (`ShowdownTuning::speed`), which a big multiplier here would trivialise.
const SPRINT_MULTIPLIER: f32 = 1.55;
/// Just under 90°, so looking straight up or down never flips the view.
const PITCH_LIMIT: f32 = 1.54;

pub struct PlayerPlugin;

impl Plugin for PlayerPlugin {
    fn build(&self, app: &mut App) {
        viewmodel::register(app);
        app.init_resource::<PlayerLooks>()
            .init_resource::<ChosenLook>()
            .add_mapped_server_message::<YouAreChemist>(Channel::Ordered)
            .add_client_message::<MoveInput>(Channel::Unreliable)
            .add_systems(
                OnEnter(AppState::MainMenu),
                |mut chosen: ResMut<ChosenLook>| chosen.0 = None,
            )
            .add_systems(
                OnEnter(AppState::Playing),
                (
                    grab_cursor,
                    load_chemist_assets,
                    spawn_host_chemist.run_if(is_authority),
                ),
            )
            // Ungated: the character creator's preview wears a look too.
            .add_systems(Update, wear_looks)
            .add_systems(
                Update,
                (
                    // Authority: runs on a dedicated server, a listen server,
                    // and in singleplayer — anywhere that is "not a remote
                    // client".
                    (
                        spawn_joining_chemists,
                        assign_player_looks.after(spawn_joining_chemists),
                        despawn_leaving_chemists,
                        expire_reconnect_grace,
                        (receive_move_input, apply_move_input).chain(),
                    )
                        .run_if(is_authority),
                    // Local presentation, runs everywhere.
                    (
                        dress_chemists,
                        tag_chemist_surfaces.after(dress_chemists).after(wear_looks),
                        attach_chemist_animation.after(dress_chemists),
                        drive_chemist_animation
                            .after(attach_chemist_animation)
                            .after(crate::stagecraft::PresentActions),
                        adopt_my_chemist,
                        hide_own_body,
                        // Reading the mouse and keyboard on the player's
                        // behalf stops while the pause menu is up — in co-op
                        // that is the *only* thing pausing does, since one
                        // peer does not get to stop the other's simulation.
                        //
                        // The explicit `.after` is load-bearing, and its
                        // absence has no error message. `apply_move_input`
                        // writes `look.yaw` back from the last `MoveInput` the
                        // authority was told about, so a `send_move_input`
                        // that runs *before* `mouse_look` reports the previous
                        // frame's yaw and the view snaps straight back to it —
                        // the symptom is being unable to turn your head at
                        // all. Stated as a constraint between the two systems
                        // rather than relying on the position of this tuple
                        // inside the outer `.chain()`, which is exactly what
                        // got lost when the pause gate was added.
                        (
                            mouse_look,
                            send_move_input.after(mouse_look),
                            // Client only — see its own doc comment. Also
                            // needs the fresh yaw `mouse_look` just wrote, for
                            // the same reason `send_move_input` does.
                            predict_local_movement
                                .after(mouse_look)
                                .run_if(not(is_authority)),
                        )
                            .run_if(crate::settings::not_paused)
                            // While capture mode's free camera is flying,
                            // the real chemist's own head/body input is
                            // suspended too — otherwise WASD would walk the
                            // actual player around underneath the shot. See
                            // `capture`'s own doc comment.
                            .run_if(crate::capture::player_follows_camera),
                        follow_chemist.run_if(crate::capture::player_follows_camera),
                    )
                        .chain(),
                )
                    .run_if(in_state(AppState::Playing)),
            );
    }
}

/// Anyone working the lab.
#[derive(Component, Serialize, Deserialize)]
pub struct Player;

/// Stable public identity of the account that owns this chemist.
///
/// Unlike [`Chemist::client`], this survives reconnects and is safe to persist
/// in `world.ron`. It carries no secret and grants no authority by itself.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerAccount(pub AccountId);

/// Authority: every look this save remembers, by account. Absent players keep
/// theirs, so it holds far more people than fit in the lab at once.
#[derive(Resource, Default)]
pub struct PlayerLooks(pub std::collections::BTreeMap<AccountId, CrewAppearance>);

/// The look this player just built in the character creator, for the next
/// chemist they become. Cleared on returning to the main menu.
#[derive(Resource, Default)]
pub struct ChosenLook(pub Option<CrewAppearance>);

/// A chemist wears the look just built in the creator, else the one this save
/// remembers, else a roll (command-line launches skip the creator). A chemist
/// carries the crew's own [`CrewAppearance`], so it replicates the same way.
#[allow(clippy::type_complexity)]
fn assign_player_looks(
    mut commands: Commands,
    local: Res<LocalAccount>,
    mut chosen: ResMut<ChosenLook>,
    mut looks: ResMut<PlayerLooks>,
    added: Query<(Entity, &PlayerAccount), (Added<PlayerAccount>, Without<CrewAppearance>)>,
) {
    for (chemist, account) in &added {
        let fresh = if account.0 == local.id {
            chosen.0.take()
        } else {
            None
        };
        let look = fresh
            .or_else(|| looks.0.get(&account.0).copied())
            .unwrap_or_else(CrewAppearance::random);
        looks.0.insert(account.0, look);
        commands.entity(chemist).insert(look);
    }
}

/// The adjectives half of [`display_name`]'s word pair.
///
/// Lab-flavoured on both sides rather than borrowed generic "cool robot"
/// name-generator wordlists — matches the game's own voice.
const NAME_ADJECTIVES: [&str; 16] = [
    "Careful", "Steady", "Quick", "Quiet", "Bold", "Sharp", "Calm", "Bright", "Keen", "Deft",
    "Brisk", "Wry", "Cool", "Neat", "Sly", "Patient",
];

const NAME_NOUNS: [&str; 16] = [
    "Beaker",
    "Flask",
    "Burner",
    "Pipette",
    "Vial",
    "Titrant",
    "Reagent",
    "Catalyst",
    "Solvent",
    "Distillate",
    "Crucible",
    "Retort",
    "Funnel",
    "Filtrate",
    "Isotope",
    "Buret",
];

/// A stable, readable label for an account, with no name ever typed anywhere.
///
/// The game has never had a "choose your name" screen, and adding one is a
/// separate design question from labelling *who is talking* in the voice
/// chat this function was built for. Deriving the label from [`AccountId`]
/// instead sidesteps that entirely: every chemist already carries a
/// replicated [`PlayerAccount`], so every peer can already compute the same
/// name for the same account with no new wire message, no change to the
/// account handshake, and no new replicated state — a pure presentation
/// function built from what already crosses the wire, the same shape
/// `speech`'s bubbles are built from `Speech`.
///
/// Hashes the account's own `Display` string (its hex form) with FNV-1a — the
/// same technique `net::fingerprint_bytes` already uses for the protocol id
/// — rather than `AccountId`'s `derive(Hash)`, so the name is guaranteed
/// stable across every build rather than resting on `DefaultHasher`'s
/// incidental (not contractually guaranteed) stability.
pub fn display_name(account: AccountId) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in account.to_string().into_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let adjective = NAME_ADJECTIVES[(hash as usize) % NAME_ADJECTIVES.len()];
    let noun = NAME_NOUNS[((hash >> 32) as usize) % NAME_NOUNS.len()];
    format!("{adjective} {noun}")
}

/// Server-side link from a chemist back to the client driving them.
///
/// Not replicated: `ClientId` is not serialisable, and no client needs to know
/// another client's connection identity.
#[derive(Component)]
pub struct Chemist {
    pub client: ClientId,
}

/// The chemist this client controls.
#[derive(Component)]
pub struct LocalPlayer;

/// The most recent movement command a chemist's client has sent.
///
/// Server-only bookkeeping, not replicated: it exists so [`apply_move_input`]
/// can move every chemist once per server frame regardless of how many — or
/// how few — [`MoveInput`] messages actually arrived that frame. `MoveInput`
/// travels over an unreliable channel, so on a lossy connection some frames
/// get none at all; without something to fall back on, a dropped packet froze
/// that chemist in place until the next one landed, which is what made the
/// joining chemist visibly stall and lag behind the host. Latching instead of
/// integrating means a lost packet just means "keep doing what you were
/// told last", exactly like dead reckoning in any other server-authoritative
/// game.
#[derive(Component, Default)]
struct MoveIntent {
    direction: Vec2,
    yaw: f32,
    /// Whether the sprint key was down. Latched with the rest of the command
    /// for the same reason: a dropped packet should mean "keep doing what you
    /// were told", not "stop sprinting until the next one lands".
    sprint: bool,
}

/// Briefly keeps a disconnected chemist and inventory intact so reconnecting
/// does not manufacture a fresh body or lose whatever they were holding.
#[derive(Component)]
struct ReconnectGrace(Timer);

const RECONNECT_GRACE_SECONDS: f32 = 60.0;

/// The camera. Not parented to the body, so head movement stays local.
#[derive(Component)]
#[require(collapse::CollapseView)]
pub struct PlayerCamera {
    pub chemist: Entity,
}

/// Yaw and pitch for the local view.
#[derive(Component, Default)]
pub struct Look {
    pub yaw: f32,
    pub pitch: f32,
}

/// Client-only prediction of the local chemist's own position, advanced
/// immediately from local input rather than waiting for the round trip
/// through the server. See [`predict_local_movement`].
///
/// Not replicated, and not read by anything gameplay-affecting: only
/// [`follow_chemist`] prefers this over the real, authoritative `Transform`
/// when it exists — which is also where the camera lives, so every raycast
/// and every highlighted panel inherits the same instant feel for free. The
/// chemist's actual `Transform`, what the server holds and what every other
/// peer sees, is untouched; this is purely how *your own* screen decides
/// where to draw *you*.
#[derive(Component)]
pub(crate) struct Predicted {
    translation: Vec3,
}

/// Tells a client which chemist is theirs.
///
/// Sent rather than inferred: `ClientId` cannot cross the wire, and the entity
/// id means nothing to the client until replicon maps it.
#[derive(Message, Serialize, Deserialize, Clone, MapEntities)]
pub struct YouAreChemist {
    #[entities]
    pub chemist: Entity,
}

/// A client's movement intent for this frame.
#[derive(Message, Serialize, Deserialize, Clone)]
pub struct MoveInput {
    /// Forward/strafe, already normalised.
    pub direction: Vec2,
    /// Which way the body faces.
    pub yaw: f32,
    /// Whether the sprint key is down.
    ///
    /// Sent rather than applied locally, because movement is
    /// server-authoritative with no prediction — see [`walk_speed`]'s own note
    /// on why a client that scaled its own speed would rubber-band.
    pub sprint: bool,
}

/// Spawns the chemist for whoever is running the world: the singleplayer
/// chemist, or the host of a listen server.
fn spawn_host_chemist(
    mut commands: Commands,
    account: Res<LocalAccount>,
    mut assign: MessageWriter<ToClients<YouAreChemist>>,
) {
    let chemist = spawn_chemist(&mut commands, ClientId::Server, account.id, 0.0);
    assign.write(ToClients {
        targets: SendTargets::Single(ClientId::Server),
        message: YouAreChemist { chemist },
    });
}

/// Gives every newly joined client a chemist of their own.
///
/// Keyed on `ConnectedAccount`, not merely `AuthorizedClient`: the wire schema
/// must match *and* the game-level account handshake must have succeeded.
///
/// The protocol check is worth keeping: reagent ids are positions in the data
/// files, so a client running different chemistry would silently mis-read
/// every solution.
type DormantChemists<'w, 's> =
    Query<'w, 's, (Entity, &'static PlayerAccount), (With<Player>, Without<Chemist>)>;

fn spawn_joining_chemists(
    mut commands: Commands,
    joined: Query<(Entity, &ConnectedAccount), Added<ConnectedAccount>>,
    existing: Query<(), With<Player>>,
    dormant: DormantChemists,
    mut assign: MessageWriter<ToClients<YouAreChemist>>,
) {
    for (client, account) in &joined {
        let id = ClientId::Client(client);
        if let Some((chemist, _)) = dormant.iter().find(|(_, owner)| owner.0 == account.0) {
            commands
                .entity(chemist)
                .insert((Chemist { client: id }, MoveIntent::default()))
                .remove::<ReconnectGrace>();
            assign.write(ToClients {
                targets: SendTargets::Single(id),
                message: YouAreChemist { chemist },
            });
            info!("chemist {} reconnected to the lab", account.0);
            continue;
        }

        // Offset each arrival so two chemists never spawn inside each other.
        let lane = existing.iter().count() as f32 * 0.9;
        let chemist = spawn_chemist(&mut commands, id, account.0, lane);
        assign.write(ToClients {
            targets: SendTargets::Single(id),
            message: YouAreChemist { chemist },
        });
        info!("another chemist joined the lab");
    }
}

/// Detaches a chemist whose client has disconnected, preserving the body and
/// inventory for a short identity-based reconnect window.
///
/// `ConnectedClient` is despawned by the networking backend the instant a
/// connection drops (see its own docs), so this is the mirror image of
/// [`spawn_joining_chemists`] rather than a poll for anything. Nothing else
pub(crate) fn despawn_leaving_chemists(
    mut commands: Commands,
    mut gone: RemovedComponents<ConnectedClient>,
    chemists: Query<(Entity, &Chemist)>,
) {
    for client in gone.read() {
        let id = ClientId::Client(client);
        for (entity, chemist) in &chemists {
            if chemist.client == id {
                commands
                    .entity(entity)
                    .remove::<(Chemist, MoveIntent)>()
                    .insert(ReconnectGrace(Timer::from_seconds(
                        RECONNECT_GRACE_SECONDS,
                        TimerMode::Once,
                    )));
            }
        }
    }
}

/// Ends the reconnect window cleanly: inventory becomes loose world items at
/// the last authoritative position before the body is removed.
fn expire_reconnect_grace(
    mut commands: Commands,
    time: Res<Time>,
    mut pending: Option<ResMut<crate::world_state::PendingWorldState>>,
    db: Option<Res<ChemDb>>,
    mut waiting: Query<(
        Entity,
        &Transform,
        &mut ReconnectGrace,
        Option<&PlayerAccount>,
        Option<&Body>,
        Option<&Bloodstream>,
        Option<&Look>,
    )>,
    mut items: Query<
        (
            Entity,
            &mut Transform,
            Option<&crate::containers::InventorySlot>,
            Option<&crate::containers::HeldBy>,
        ),
        // A chemist's own body is never one of its held items — `InventorySlot`
        // and `HeldBy` are both `Option` here (an item can be owned by inventory
        // slot *or* held-by, or briefly neither), so without this the query would
        // otherwise match every `Transform` in the world, including the very
        // waiting chemist `waiting` already borrows `Transform` from above.
        Without<ReconnectGrace>,
    >,
) {
    for (chemist, transform, mut grace, account, body, blood, look) in &mut waiting {
        grace.0.tick(time.delta());
        if !grace.0.just_finished() {
            continue;
        }
        let mut dropped = 0_u32;
        for (item, mut item_transform, inventory, held) in &mut items {
            let owned = inventory.is_some_and(|slot| slot.owner == chemist)
                || held.is_some_and(|held| held.0 == chemist);
            if !owned {
                continue;
            }
            dropped += 1;
            item_transform.translation = transform.translation
                + Vec3::new((dropped as f32 - 1.0) * 0.22, -EYE_HEIGHT + 0.25, 0.0);
            commands
                .entity(item)
                .remove::<crate::containers::InventorySlot>()
                .remove::<crate::containers::HeldBy>();
        }
        if let (Some(pending), Some(db), Some(account), Some(body), Some(blood)) =
            (pending.as_deref_mut(), db.as_deref(), account, body, blood)
        {
            pending.remember_departing_player(
                account.0,
                transform,
                look.map_or(0.0, |look| look.yaw),
                body,
                blood,
                db,
            );
        }
        commands.entity(chemist).despawn();
        info!("a disconnected chemist's reconnect window expired");
    }
}

fn spawn_chemist(
    commands: &mut Commands,
    client: ClientId,
    account: AccountId,
    lane: f32,
) -> Entity {
    commands
        .spawn((
            Player,
            PlayerAccount(account),
            Chemist { client },
            MoveIntent::default(),
            Look::default(),
            InteractionMode::default(),
            Focus::default(),
            // A chemist is a person now. Both replicate, so each end can see
            // how the other is doing without asking.
            Body::default(),
            Bloodstream::default(),
            Transform::from_xyz(lab::SPAWN_SPOT.x + lane, EYE_HEIGHT, lab::SPAWN_SPOT.z),
            Visibility::default(),
            Replicated,
            crate::until_we_leave_the_lab(),
        ))
        .id()
}

/// Attaches the camera once the server says which chemist is ours.
///
/// Also fits out the chemist with the components that drive a first-person
/// view. On the authority they are already there from [`spawn_chemist`], which
/// is what `insert_if_new` protects — re-inserting would wipe the yaw the
/// player is currently holding. On a joining client none of them exist: the
/// chemist arrived over the wire carrying only what is replicated, and
/// `Look`, `Focus` and `InteractionMode` are all deliberately local. Without
/// this a client can turn its head but cannot walk, aim or use anything,
/// because every system driving those filters on components it does not have.
fn adopt_my_chemist(mut commands: Commands, mut assigned: MessageReader<YouAreChemist>) {
    for message in assigned.read() {
        commands
            .entity(message.chemist)
            .insert(LocalPlayer)
            .insert_if_new((
                Look::default(),
                Focus::default(),
                InteractionMode::default(),
            ));
        commands.spawn((
            Camera3d::default(),
            // Small contact shading ties furniture feet and wall mounts to
            // the station. FXAA keeps edges readable without temporal blur.
            ScreenSpaceAmbientOcclusion {
                quality_level: ScreenSpaceAmbientOcclusionQualityLevel::High,
                constant_object_thickness: 0.25,
            },
            Msaa::Off,
            Fxaa::default(),
            // Physical station sounds use the camera as the listener so
            // panning follows the chemist's head, not the replicated body.
            SpatialListener::new(0.18),
            PlayerCamera {
                chemist: message.chemist,
            },
            Transform::from_xyz(0.0, EYE_HEIGHT, 2.6),
            crate::until_we_leave_the_lab(),
        ));
    }
}

/// Every species a chemist can be, in [`CrewSpecies`] order: the crew's own
/// rigs, so a chemist is built exactly like the people they serve.
#[derive(Resource)]
pub(crate) struct ChemistAssets {
    models: Vec<ChemistModel>,
    /// Shared: every graph is built from the same clip manifest, so a node
    /// index means the same clip in each.
    animation_nodes: CharacterNodes,
}

pub(crate) struct ChemistModel {
    pub(crate) scene: Handle<WorldAsset>,
    pub(crate) animation_graph: Handle<AnimationGraph>,
}

impl ChemistAssets {
    pub(crate) fn model(&self, species: CrewSpecies) -> &ChemistModel {
        &self.models[species as usize]
    }

    pub(crate) fn animation_nodes(&self) -> &CharacterNodes {
        &self.animation_nodes
    }

    /// Placeholder handles for every species, for tests with no asset server.
    #[cfg(test)]
    pub(crate) fn placeholder(animation_graph: Handle<AnimationGraph>, nodes: CharacterNodes) -> Self {
        Self {
            models: CrewSpecies::ALL
                .map(|_| ChemistModel {
                    scene: Handle::default(),
                    animation_graph: animation_graph.clone(),
                })
                .into(),
            animation_nodes: nodes,
        }
    }
}

pub(crate) fn load_chemist_assets(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut animation_graphs: ResMut<Assets<AnimationGraph>>,
) {
    let mut animation_nodes = None;
    let models = CrewSpecies::ALL
        .map(|species| {
            let path = species.model_path();
            let (graph, nodes) =
                load_character_graph(&mut commands, &asset_server, &mut animation_graphs, path);
            debug_assert!(animation_nodes.is_none_or(|first| first == nodes));
            animation_nodes = Some(nodes);
            ChemistModel {
                scene: asset_server.load(GltfAssetLabel::Scene(0).from_asset(path)),
                animation_graph: graph,
            }
        })
        .into();
    commands.insert_resource(ChemistAssets {
        models,
        animation_nodes: animation_nodes.expect("at least one species"),
    });
}

/// A species scene dressed in one look: a chemist's body, your own
/// first-person arms, or the character creator's preview. See [`wear_looks`].
#[derive(Component, Clone, Copy)]
pub(crate) struct WornLook(pub(crate) CrewAppearance);

/// As a [`WornLook`] scene spawns, shows only its plain body and chosen hair,
/// and gives each mesh a private material in the look's colours. Chemists
/// wear Chemistry's colour and never the crew's mutation or Cult forms.
#[allow(clippy::type_complexity)]
pub(crate) fn wear_looks(
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut nodes: Query<
        (
            Entity,
            &Name,
            Option<&mut Visibility>,
            Option<&mut MeshMaterial3d<StandardMaterial>>,
        ),
        Added<Name>,
    >,
    parents: Query<&ChildOf>,
    worn: Query<&WornLook>,
) {
    for (entity, name, visibility, material) in &mut nodes {
        let Some(look) = worn_ancestor(entity, &parents, &worn) else {
            continue;
        };
        let name = name.as_str();
        if let (Some(shown), Some(mut visibility)) = (
            appearance::marker_visible(name, &look, 0, CultOutfit::Civilian),
            visibility,
        ) {
            *visibility = if shown {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            };
        }
        if let Some(mut material) = material {
            let Some(mut source) = materials.get(&material.0).cloned() else {
                continue;
            };
            source.base_color = appearance::part_color(
                name,
                "Chemistry",
                &look,
                CultOutfit::Civilian,
                source.base_color,
            );
            material.0 = materials.add(source);
        }
    }
}

fn worn_ancestor(
    mut entity: Entity,
    parents: &Query<&ChildOf>,
    worn: &Query<&WornLook>,
) -> Option<CrewAppearance> {
    for _ in 0..64 {
        if let Ok(look) = worn.get(entity) {
            return Some(look.0);
        }
        entity = parents.get(entity).ok()?.parent();
    }
    None
}

/// The imported visual root, and the chemist it belongs to.
///
/// `rest` and `rest_rotation` let `fx::animate_chemist_body` compute this
/// frame's wobble from a fixed reference pose instead of accumulating drift.
#[derive(Component)]
pub(crate) struct ChemistBody {
    pub(crate) chemist: Entity,
    pub(crate) rest: Vec3,
    pub(crate) rest_rotation: Quat,
    species: CrewSpecies,
}

/// A privately cloned material below an imported chemist scene.
#[derive(Component)]
pub(crate) struct ChemistSurface {
    pub(crate) chemist: Entity,
    pub(crate) base_color: Color,
    pub(crate) base_alpha_mode: AlphaMode,
}

#[derive(Component)]
struct ChemistAnimationController {
    chemist: Entity,
    current: CharacterAnimation,
    reaction: ReactionSelection,
    last_position: Option<Vec3>,
    last_velocity: Vec3,
    motion_hold: f32,
}

/// Gives every chemist something to look at: their own species, in their own
/// colours.
///
/// Runs on both ends against the replicated [`CrewAppearance`], so it covers
/// a chemist spawned locally and one that arrived by replication without
/// either being a special case. Keyed on the look rather than `Added<Player>`
/// because the authority assigns it a frame after the chemist spawns, and a
/// client can receive the two apart. The mesh is deliberately not replicated:
/// it is presentation, and the other end can build it from the look alone.
#[allow(clippy::type_complexity)]
pub(crate) fn dress_chemists(
    mut commands: Commands,
    assets: Option<Res<ChemistAssets>>,
    chemists: Query<(Entity, &CrewAppearance), (With<Player>, Changed<CrewAppearance>)>,
    children: Query<&Children>,
    bodies: Query<(), With<ChemistBody>>,
) {
    let Some(assets) = assets else {
        return;
    };
    for (chemist, look) in &chemists {
        if let Ok(children) = children.get(chemist) {
            for child in children.iter().filter(|child| bodies.contains(*child)) {
                commands.entity(child).despawn();
            }
        }
        // A replicated chemist arrives without `Visibility` — it is
        // presentation, so it is not on the wire — and a parent that has none
        // cannot propagate it to the parts below. Without this the other
        // chemist's body is built correctly and then never drawn.
        commands
            .entity(chemist)
            .insert_if_new(Visibility::default());

        // The chemist's own transform sits at eye height, so the body hangs
        // below it with its feet on the floor, as a crew member's does below
        // `BODY_OFFSET`.
        // `Visibility` is spelled out rather than left to `Mesh3d`'s required
        // components, because `hide_own_body` writes it: a part that only got
        // one implicitly is a part the hiding query cannot see.
        let body_rest = Vec3::new(0.0, crate::crew::BODY_OFFSET - EYE_HEIGHT, 0.0);
        let body_rotation = Quat::from_rotation_y(std::f32::consts::PI);
        commands.spawn((
            Name::new("player chemistry character"),
            WorldAssetRoot(assets.model(look.species).scene.clone()),
            // The camera and movement convention face -Z at zero yaw, while
            // Blender's authored character faces +Z after glTF conversion.
            Transform::from_translation(body_rest).with_rotation(body_rotation),
            Visibility::default(),
            ChemistBody {
                chemist,
                rest: body_rest,
                rest_rotation: body_rotation,
                species: look.species,
            },
            WornLook(*look),
            ChildOf(chemist),
        ));
    }
}

fn chemist_visual_ancestor(
    mut entity: Entity,
    parents: &Query<&ChildOf>,
    visuals: &Query<&ChemistBody>,
) -> Option<Entity> {
    for _ in 0..64 {
        if visuals.contains(entity) {
            return Some(entity);
        }
        entity = parents.get(entity).ok()?.parent();
    }
    None
}

fn tag_chemist_surfaces(
    mut commands: Commands,
    mut materials: ResMut<Assets<StandardMaterial>>,
    meshes: Query<
        (Entity, &MeshMaterial3d<StandardMaterial>),
        (With<Mesh3d>, Without<ChemistSurface>),
    >,
    parents: Query<&ChildOf>,
    visuals: Query<&ChemistBody>,
) {
    for (entity, material) in &meshes {
        let Some(visual_entity) = chemist_visual_ancestor(entity, &parents, &visuals) else {
            continue;
        };
        let Ok(visual) = visuals.get(visual_entity) else {
            continue;
        };
        let Some(source) = materials.get(&material.0).cloned() else {
            continue;
        };
        let base_color = source.base_color;
        let base_alpha_mode = source.alpha_mode;
        commands.entity(entity).insert((
            MeshMaterial3d(materials.add(source)),
            ChemistSurface {
                chemist: visual.chemist,
                base_color,
                base_alpha_mode,
            },
        ));
    }
}

fn attach_chemist_animation(
    mut commands: Commands,
    assets: Option<Res<ChemistAssets>>,
    mut players: Query<(Entity, &mut AnimationPlayer), Added<AnimationPlayer>>,
    parents: Query<&ChildOf>,
    visuals: Query<&ChemistBody>,
) {
    let Some(assets) = assets else {
        return;
    };
    for (entity, mut player) in &mut players {
        let Some(visual_entity) = chemist_visual_ancestor(entity, &parents, &visuals) else {
            continue;
        };
        let Ok(visual) = visuals.get(visual_entity) else {
            continue;
        };
        let initial = CharacterAnimation::Idle;
        let mut transitions = AnimationTransitions::new();
        transitions
            .play(
                &mut player,
                assets.animation_nodes[initial as usize],
                Duration::ZERO,
            )
            .repeat();
        commands.entity(entity).insert((
            AnimationGraphHandle(assets.model(visual.species).animation_graph.clone()),
            transitions,
            ChemistAnimationController {
                chemist: visual.chemist,
                current: initial,
                reaction: ReactionSelection::default(),
                last_position: None,
                last_velocity: Vec3::ZERO,
                motion_hold: 0.0,
            },
        ));
    }
}

fn drive_chemist_animation(
    mut commands: Commands,
    time: Res<Time>,
    assets: Option<Res<ChemistAssets>>,
    performances: Query<&crate::stagecraft::Performance>,
    bloods: Query<(
        &Bloodstream,
        Option<&crate::body::Body>,
        Option<&crate::machines::AgitationRun>,
    )>,
    intents: Query<&MoveIntent>,
    transforms: Query<&Transform>,
    held: Query<(
        &crate::containers::HeldBy,
        Option<&crate::containers::InventorySlot>,
    )>,
    mut players: Query<(
        Entity,
        &mut AnimationPlayer,
        &mut AnimationTransitions,
        &mut ChemistAnimationController,
    )>,
) {
    let Some(assets) = assets else {
        return;
    };
    for (rig, mut player, mut transitions, mut controller) in &mut players {
        let Ok((blood, body, agitating)) = bloods.get(controller.chemist) else {
            continue;
        };
        // MoveIntent belongs to the authority. Remote observers still see the
        // gait through replicated displacement, held between network updates.
        controller.motion_hold = (controller.motion_hold - time.delta_secs()).max(0.0);
        let mut fall_velocity = controller.last_velocity;
        if let Ok(at) = transforms.get(controller.chemist) {
            if let Some(old) = controller.last_position {
                let displacement = at.translation - old;
                if displacement.length_squared() > 0.000004 {
                    fall_velocity = displacement / time.delta_secs().max(1.0 / 120.0);
                    controller.last_velocity = fall_velocity;
                } else if controller.motion_hold <= 0.0 {
                    fall_velocity = Vec3::ZERO;
                    controller.last_velocity = Vec3::ZERO;
                }
            }
            if controller
                .last_position
                .is_some_and(|old| old.distance_squared(at.translation) > 0.000004)
            {
                controller.motion_hold = 0.15;
            }
            controller.last_position = Some(at.translation);
        }
        let moving = controller.motion_hold > 0.0
            || intents
                .get(controller.chemist)
                .is_ok_and(|intent| intent.direction != Vec2::ZERO);
        let action = performances
            .get(controller.chemist)
            .ok()
            .and_then(|p| p.animation(&blood.0));
        let desired = controller.reaction.resolve(
            &blood.0,
            AnimationContext {
                moving,
                collapsed: body.is_some_and(|b| b.0.collapsed),
                action,
                ..default()
            },
            time.delta_secs(),
        );
        let node = controller.reaction.node(desired, &assets.animation_nodes);
        let speed = character_animation_speed(&blood.0, desired);
        if desired != controller.current || transitions.get_main_animation() != Some(node) {
            // Keep the current beat when only expression strength changes.
            let seek = if desired == controller.current {
                transitions
                    .get_main_animation()
                    .and_then(|old| player.animation(old))
                    .map(|active| active.seek_time())
            } else {
                None
            }
            .unwrap_or_else(|| symptom_start_time(controller.chemist, desired));
            transitions
                .play(&mut player, node, Duration::from_millis(260))
                .repeat()
                .set_speed(speed)
                .set_seek_time(seek);
            commands
                .entity(controller.chemist)
                .insert(PresentedSymptom(desired.authored_symptom()));
            crate::character_animation::update_ragdoll(
                &mut commands,
                rig,
                controller.current,
                desired,
                fall_velocity,
                Some((controller.chemist, EYE_HEIGHT)),
            );
            controller.current = desired;
        } else if let Some(active) = player.animation_mut(node) {
            active.set_speed(speed);
        }
        crate::character_animation::drive_holds(
            &mut player,
            &assets.animation_nodes,
            false,
            crate::character_animation::hands_full(controller.chemist, held.iter()),
            crate::character_animation::swirling_arm(controller.chemist, agitating, &held),
            controller.current,
            time.delta_secs(),
        );
    }
}

/// Hides your own body from your own camera.
///
/// Reconciled every frame rather than done once at adoption, because the two
/// halves arrive in either order: on a client the chemist can be replicated in
/// before the message naming it, or after.
fn hide_own_body(
    capture: Option<Res<crate::capture::CaptureState>>,
    local: Query<Entity, With<LocalPlayer>>,
    mut parts: Query<(&ChemistBody, &mut Visibility)>,
) {
    let me = local.single().ok();
    for (part, mut visibility) in &mut parts {
        let wanted = if Some(part.chemist) == me && !capture.as_ref().is_some_and(|s| s.free_camera)
        {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        };
        if *visibility != wanted {
            *visibility = wanted;
        }
    }
}

fn grab_cursor(mut cursor: Single<&mut CursorOptions>) {
    cursor.visible = false;
    cursor.grab_mode = CursorGrabMode::Locked;
}

fn mouse_look(
    mut motion: MessageReader<MouseMotion>,
    input: Option<Res<crate::local_input::LocalInputFrame>>,
    time: Res<Time>,
    cursor: Single<&CursorOptions>,
    settings: Res<crate::settings::Settings>,
    mut players: Query<
        (
            &mut Look,
            &InteractionMode,
            Option<&Body>,
            Option<&Bloodstream>,
        ),
        With<LocalPlayer>,
    >,
) {
    let raw_delta: Vec2 = motion.read().map(|m| m.delta).sum();
    let mouse_delta = if cursor.grab_mode == CursorGrabMode::None {
        Vec2::ZERO
    } else {
        input
            .as_ref()
            .map_or(raw_delta, |input| input.mouse_displacement)
    };
    let delta = mouse_delta * settings.mouse_sensitivity
        + input.as_ref().map_or(Vec2::ZERO, |input| {
            input.look_rate * time.delta_secs()
                + input.controller_look_displacement * settings.mouse_sensitivity
        });
    if delta == Vec2::ZERO {
        return;
    }
    for (mut look, mode, body, blood) in &mut players {
        if !mode.is_roaming()
            || body.is_some_and(|body| body.0.collapsed)
            || blood.is_some_and(|blood| blood.0.incapacitated() || blood.0.knocked_down())
        {
            continue;
        }
        look.yaw -= delta.x;
        look.pitch = (look.pitch - delta.y).clamp(-PITCH_LIMIT, PITCH_LIMIT);
    }
}

/// How long an unchanged movement command may go unsent.
///
/// `MoveInput` rides [`Channel::Unreliable`], which makes "only send it when it
/// changes" a trap on its own: the single packet carrying "I let go of W" can
/// be dropped, and the server would go on walking a chemist who has stopped,
/// with nothing to correct it. Re-asserting the current command at this cadence
/// bounds how long any such loss can last, while still cutting a genuinely idle
/// client — nobody moving, nobody looking around, someone reading the reference
/// book — from a packet every frame to ten a second.
const MOVE_INPUT_RESEND_SECONDS: f32 = 0.1;

/// Reads this frame's local movement intent from the keyboard:
/// forward/strafe (already normalised) and whether sprint is held.
///
/// Shared by [`send_move_input`], which reports it to the server, and
/// [`predict_local_movement`], which acts on it immediately — so the two can
/// never disagree about what the player just pressed.
fn read_move_intent(
    keys: &ButtonInput<KeyCode>,
    settings: &crate::settings::Settings,
    mode: &InteractionMode,
    input: Option<&crate::local_input::LocalInputFrame>,
) -> (Vec2, bool) {
    if !mode.is_roaming() {
        return (Vec2::ZERO, false);
    }
    if let Some(input) = input {
        return (
            input.movement,
            input.held(crate::local_input::Action::Sprint),
        );
    }
    // Minimal headless fixtures can omit the input plugin. The live application
    // always supplies the shared frame, including fractional analog magnitude.
    (
        crate::local_input::keyboard_movement(keys, &settings.bindings),
        keys.pressed(settings.bindings.sprint),
    )
}

fn send_move_input(
    time: Res<Time>,
    input: Option<Res<crate::local_input::LocalInputFrame>>,
    keys: Res<ButtonInput<KeyCode>>,
    settings: Res<crate::settings::Settings>,
    players: Query<(&Look, &InteractionMode), With<LocalPlayer>>,
    mut outgoing: MessageWriter<MoveInput>,
    mut last: Local<Option<(Vec2, f32, bool)>>,
    mut since_send: Local<f32>,
) {
    let Ok((look, mode)) = players.single() else {
        return;
    };

    let (direction, sprint) = read_move_intent(&keys, &settings, mode, input.as_deref());

    // Any change goes out the same frame, so this costs no responsiveness —
    // note that includes mouse-look, since `yaw` is part of the command, and
    // sprinting, which has to be in the comparison or letting go of Shift
    // while still holding W would never be reported.
    *since_send += time.delta_secs();
    let command = (direction, look.yaw, sprint);
    if *last == Some(command) && *since_send < MOVE_INPUT_RESEND_SECONDS {
        return;
    }
    *last = Some(command);
    *since_send = 0.0;

    outgoing.write(MoveInput {
        direction,
        yaw: look.yaw,
        sprint,
    });
}

/// How fast this chemist is currently moving.
///
/// Read on the server inside [`apply_move_input`], never on the client. That is
/// not incidental: movement is server-authoritative with no prediction, so if
/// the client scaled its own speed the two would disagree and the player would
/// rubber-band every time they took a stimulant.
fn walk_speed(blood: &Bloodstream, body: &Body, sprinting: bool) -> f32 {
    if body.0.collapsed || blood.0.incapacitated() {
        return 0.0;
    }
    // The simulation owns how every status contributes: chill, choking,
    // sedation and focus now matter here alongside the original haste/sluggish
    // pair, and combinations stay deterministic and identical for players and
    // ordinary crew.
    let factor = blood.0.movement_multiplier();
    // Multiplied on top of the chemical factor rather than folded into it, so
    // a sprinting chemist who is also sluggish is still slower than a walking
    // one who is not — the drug is a state you are in, the sprint is a thing
    // you are doing.
    let sprint = if sprinting { SPRINT_MULTIPLIER } else { 1.0 };
    WALK_SPEED * factor * sprint
}

/// Latches the newest movement command per chemist. Does not move anyone —
/// see [`apply_move_input`] for why that is a separate step.
fn receive_move_input(
    mut inputs: MessageReader<FromClient<MoveInput>>,
    mut chemists: Query<(&Chemist, &mut MoveIntent)>,
) {
    for input in inputs.read() {
        let Some((_, mut intent)) = chemists
            .iter_mut()
            .find(|(chemist, _)| chemist.client == input.client_id)
        else {
            continue;
        };
        intent.direction = input.direction;
        intent.yaw = input.yaw;
        intent.sprint = input.sprint;
    }
}

/// Server-side movement. The only place a chemist's position changes.
///
/// Moves every chemist once per server frame from their latched
/// [`MoveIntent`], never once per message received. `MoveInput` rides an
/// unreliable channel, so message arrival is bursty: a frame that happens to
/// receive two queued packets must not walk the chemist twice as far, and a
/// frame that receives none — the ordinary cost of a dropped unreliable
/// packet — must not freeze them either. Both used to happen, because the
/// old version multiplied `time.delta_secs()` by however many `MoveInput`
/// messages arrived that frame instead of by frames elapsed: on a lossy
/// connection that reads as one chemist visibly lagging behind the other.
fn apply_move_input(
    time: Res<Time>,
    mut chemists: Query<
        (&mut Transform, &mut Look, &MoveIntent, &Body, &Bloodstream),
        With<Chemist>,
    >,
    solids: Query<(&Transform, &Solid), Without<Chemist>>,
    areas: Res<lab::WalkableAreas>,
) {
    for (mut transform, mut look, intent, body, blood) in &mut chemists {
        // Compared before writing. `Transform` is replicated and `Look` drives
        // the camera, so an unconditional write here re-broadcast a chemist
        // standing perfectly still at frame rate and re-ran transform
        // propagation for their whole body hierarchy every frame. This cannot
        // simply move below the idle guard instead — turning on the spot has
        // `direction == ZERO` and must still rotate.
        let facing = Quat::from_rotation_y(intent.yaw);
        if transform.rotation != facing {
            transform.rotation = facing;
        }
        if look.yaw != intent.yaw {
            look.yaw = intent.yaw;
        }
        if intent.direction == Vec2::ZERO {
            continue;
        }

        let speed = walk_speed(blood, body, intent.sprint);
        if speed <= 0.0 {
            continue;
        }

        let local = Vec3::new(intent.direction.x, 0.0, intent.direction.y);
        let step = Quat::from_rotation_y(intent.yaw) * local;
        let mut position = transform.translation + step * speed * time.delta_secs();

        for (solid_transform, solid) in &solids {
            position = push_out(position, solid_transform.translation, solid.half_extents);
        }
        // Backstop behind the walls, for corners and the seams where two wall
        // runs meet. It used to be a clamp to one rectangle, which was only ever
        // correct while the lab was a single room: against the five-room suite
        // it would have snapped anyone who stepped through a doorway straight
        // back into the hall.
        position = areas.contain_on_surface(position, PLAYER_RADIUS, EYE_HEIGHT);

        transform.translation = position;
    }
}

/// Advances [`Predicted`] from local input immediately, instead of waiting
/// for [`apply_move_input`]'s result to complete a round trip through the
/// server and back.
///
/// The authoritative `Transform` a client receives by replication is always
/// at least one round trip stale — barely visible on a LAN, plainly choppy
/// over anything slower (`net::steam`'s relayed transport chiefly, which
/// never even attempts a direct connection). Resolves collision with the
/// same [`push_out`]/[`WalkableAreas::contain`] `apply_move_input` uses, so a
/// future change to how a chemist collides with a wall lands on both without
/// anyone having to remember to update this too.
///
/// Reconciliation is a hard rebase, not a replay: whenever a fresh
/// authoritative `Transform` lands (`authoritative.is_changed()`, which on a
/// client only ever fires from an incoming replication write, since nothing
/// client-side still writes this chemist's `Transform`), the prediction
/// snaps its baseline to it and keeps predicting forward from there. That
/// gives up a little accuracy — a small pop backward once per round trip,
/// bounded by how far you can run in that time — in exchange for never
/// needing to buffer or replay past input.
///
/// `run_if(not(is_authority))`: the host's own chemist is already moved with
/// zero latency by `apply_move_input` running in the very same process, so
/// predicting it too would just be a second writer contesting the one
/// `Predicted` a joining client actually needs this for.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn predict_local_movement(
    time: Res<Time>,
    input: Option<Res<crate::local_input::LocalInputFrame>>,
    keys: Res<ButtonInput<KeyCode>>,
    settings: Res<crate::settings::Settings>,
    solids: Query<(&Transform, &Solid), Without<Chemist>>,
    areas: Res<lab::WalkableAreas>,
    mut commands: Commands,
    seed: Query<(Entity, &Transform), (With<LocalPlayer>, Without<Predicted>)>,
    mut chemist: Query<
        (
            Ref<Transform>,
            &Look,
            &InteractionMode,
            &Body,
            &Bloodstream,
            &mut Predicted,
        ),
        With<LocalPlayer>,
    >,
) {
    // Seeds `Predicted` from whichever real `Transform` the chemist already
    // holds — replicated in, or set at `spawn_chemist` for the host's own —
    // rather than a default that would pop the camera to the origin for one
    // frame. The insertion lands next frame (`Commands` are deferred), which
    // is also why the `chemist` query below finds nothing yet the very frame
    // this runs; that is a quiet no-op, not a bug.
    for (entity, transform) in &seed {
        commands.entity(entity).insert(Predicted {
            translation: transform.translation,
        });
    }

    let Ok((authoritative, look, mode, body, blood, mut predicted)) = chemist.single_mut() else {
        return;
    };

    if authoritative.is_changed() {
        predicted.translation = authoritative.translation;
    }

    let (direction, sprint) = read_move_intent(&keys, &settings, mode, input.as_deref());
    if direction == Vec2::ZERO {
        return;
    }
    let speed = walk_speed(blood, body, sprint);
    if speed <= 0.0 {
        return;
    }

    let local = Vec3::new(direction.x, 0.0, direction.y);
    let step = Quat::from_rotation_y(look.yaw) * local;
    let mut position = predicted.translation + step * speed * time.delta_secs();
    for (solid_transform, solid) in &solids {
        position = push_out(position, solid_transform.translation, solid.half_extents);
    }
    predicted.translation = areas.contain_on_surface(position, PLAYER_RADIUS, EYE_HEIGHT);
}

/// Keeps the camera on the chemist's shoulders, aimed by local yaw and pitch.
///
/// `Option<&Predicted>` rather than requiring it: the host's own chemist
/// never gets one (`predict_local_movement` only runs `not(is_authority)`),
/// and a joining client's chemist does not have one yet for its first frame
/// or two — both fall back to the plain, authoritative `Transform`, exactly
/// what this read before prediction existed.
pub(crate) type LocalChemists<'w, 's> = Query<
    'w,
    's,
    (
        &'static Transform,
        &'static Look,
        Option<&'static Predicted>,
        Option<&'static Body>,
        Option<&'static Bloodstream>,
        Option<&'static CrewAppearance>,
    ),
    (With<LocalPlayer>, Without<PlayerCamera>),
>;

/// Where your eyes are above the floor: a human's [`EYE_HEIGHT`], scaled by
/// your species' height. The chemist itself always stands at `EYE_HEIGHT`;
/// only the camera moves, so a Cairn looms over the bench and a Brine peers
/// over it.
pub(crate) fn eye_height(look: Option<&CrewAppearance>) -> f32 {
    EYE_HEIGHT * look.map_or(1.0, |look| look.species.height_scale())
}

/// `pub(crate)` since M12, so `fx`'s camera-effect systems can order
/// themselves `.after(follow_chemist)` from a separate plugin — Bevy resolves
/// `.after(some_fn)` by the system's type, not by which `add_systems` call it
/// came from, so this is enough to guarantee the shake/tint/sway layer always
/// composes on top of this frame's base camera placement rather than racing
/// it.
pub(crate) fn follow_chemist(
    time: Res<Time>,
    chemists: LocalChemists,
    mut cameras: Query<(&mut Transform, &PlayerCamera, &mut collapse::CollapseView)>,
) {
    for (mut camera, target, mut collapse) in &mut cameras {
        let Ok((chemist, look, predicted, body, blood, appearance)) = chemists.get(target.chemist)
        else {
            continue;
        };
        let eye = eye_height(appearance);
        camera.translation = predicted.map_or(chemist.translation, |p| p.translation)
            + Vec3::Y * (eye - EYE_HEIGHT);
        camera.rotation = Quat::from_rotation_y(look.yaw) * Quat::from_rotation_x(look.pitch);
        collapse.apply(
            &mut camera,
            look,
            eye,
            body.is_some_and(|body| body.0.collapsed),
            // A slip falls and gets back up exactly like waking from sedation.
            blood.is_some_and(|blood| blood.0.incapacitated() || blood.0.knocked_down()),
            time.delta_secs(),
        );
    }
}

/// Pushes `position` out of an axis-aligned box, along whichever horizontal
/// axis it has penetrated least.
///
/// Resolution remains horizontal, but only boxes overlapping the player's
/// current vertical body span participate. That keeps door headers harmless
/// and separates the ground floor from underfloor tunnel structure.
fn push_out(position: Vec3, center: Vec3, half_extents: Vec3) -> Vec3 {
    push_out_at_height(position, center, half_extents, EYE_HEIGHT)
}

fn push_out_at_height(position: Vec3, center: Vec3, half_extents: Vec3, body_offset: f32) -> Vec3 {
    let body_min_y = position.y - body_offset;
    let body_max_y = body_min_y + EYE_HEIGHT + 0.15;
    let solid_min_y = center.y - half_extents.y;
    let solid_max_y = center.y + half_extents.y;
    if body_max_y <= solid_min_y || body_min_y >= solid_max_y {
        return position;
    }

    let dx = position.x - center.x;
    let dz = position.z - center.z;
    let overlap_x = half_extents.x + PLAYER_RADIUS - dx.abs();
    let overlap_z = half_extents.z + PLAYER_RADIUS - dz.abs();

    if overlap_x <= 0.0 || overlap_z <= 0.0 {
        return position;
    }

    let mut resolved = position;
    if overlap_x < overlap_z {
        resolved.x += overlap_x * dx.signum();
    } else {
        resolved.z += overlap_z * dz.signum();
    }
    resolved
}

/// Resolves an externally-forced body displacement against the same walls and
/// walkable floors as ordinary movement. The root's standing height must match
/// its owner: NPC roots are at body centre, while player roots are at eye height.
pub(crate) fn resolve_forced_body_position<'a>(
    start: Vec3,
    displacement: Vec3,
    body_offset: f32,
    solids: impl IntoIterator<Item = (&'a Transform, &'a Solid)> + Clone,
    areas: Option<&lab::WalkableAreas>,
) -> Vec3 {
    // Resolve in short segments. Checking only the final destination lets a
    // strong pulse tunnel clean through a thin wall when that destination is
    // already beyond the solid's far face.
    let segments = (displacement.length() / (PLAYER_RADIUS * 0.5))
        .ceil()
        .max(1.0) as usize;
    let step = displacement / segments as f32;
    let mut position = start;
    for _ in 0..segments {
        position += step;
        for (solid_transform, solid) in solids.clone() {
            position = push_out_at_height(
                position,
                solid_transform.translation,
                solid.half_extents,
                body_offset,
            );
        }
        if let Some(areas) = areas {
            position = areas.contain_on_surface(position, PLAYER_RADIUS, body_offset);
        }
    }
    position
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::state::app::StatesPlugin;
    use bevy::time::TimeUpdateStrategy;
    use bevy_replicon::test_app::{ServerTestAppExt, TestClientEntity};

    use super::*;

    #[test]
    fn the_same_account_always_gets_the_same_name() {
        let account = AccountId::from_bytes([7; 16]);
        assert_eq!(display_name(account), display_name(account));
    }

    #[test]
    fn different_accounts_usually_get_different_names() {
        // "Usually" is honest: 256 names is a small space and a genuine
        // collision is not a bug, only unlikely. Across sixteen consecutive
        // accounts at least one distinct name must appear, or the hash is
        // not doing its job at all (e.g. only reading one byte).
        let names: std::collections::HashSet<String> = (0..16u8)
            .map(|i| display_name(AccountId::from_bytes([i; 16])))
            .collect();
        assert!(
            names.len() > 1,
            "sixteen different accounts produced only one name"
        );
    }

    #[test]
    fn a_name_is_always_two_real_words() {
        let account = AccountId::from_bytes([200; 16]);
        let name = display_name(account);
        let words: Vec<&str> = name.split(' ').collect();
        assert_eq!(words.len(), 2, "expected \"Adjective Noun\", got {name:?}");
        assert!(NAME_ADJECTIVES.contains(&words[0]));
        assert!(NAME_NOUNS.contains(&words[1]));
    }

    /// Bevy validates query aliasing while a system is initialized — the same
    /// technique `audio::machine_loop_queries_are_disjoint_at_runtime` already
    /// uses. This caught a real runtime B0001: `items` had no filter excluding
    /// the very chemist `waiting` already borrows `Transform` from, so without
    /// `Without<ReconnectGrace>` the two queries could alias on any waiting
    /// chemist's own body.
    #[test]
    fn reconnect_grace_queries_are_disjoint_at_runtime() {
        let mut world = World::new();
        let mut schedule = Schedule::default();
        schedule.add_systems(expire_reconnect_grace);
        schedule.initialize(&mut world).unwrap();
    }

    #[test]
    fn collision_ignores_structure_on_the_other_station_level() {
        let ground = Vec3::new(0.2, EYE_HEIGHT, 0.0);
        let header = push_out(ground, Vec3::new(0.0, 2.75, 0.0), Vec3::new(0.5, 0.45, 0.5));
        assert_eq!(header, ground, "an overhead header blocked the doorway");

        let lower_wall = Vec3::new(0.0, -2.0, 0.0);
        let lower_half = Vec3::new(0.5, 1.6, 0.5);
        assert_eq!(
            push_out(ground, lower_wall, lower_half),
            ground,
            "underfloor structure blocked the ground floor",
        );

        let lower_body = Vec3::new(0.2, -3.6 + EYE_HEIGHT, 0.0);
        assert_ne!(
            push_out(lower_body, lower_wall, lower_half),
            lower_body,
            "the lower tunnel wall did not block a body on its own level",
        );
    }

    /// A chemist as a joining client receives one: replication delivers the
    /// components on the wire and nothing else. `Look`, `Focus` and
    /// `InteractionMode` are all deliberately local, so they are absent here
    /// exactly as they are absent in a real client's world.
    #[test]
    fn look_queries_are_disjoint_at_runtime() {
        // B0001 only surfaces when a schedule initializes these, which no
        // build, clippy or ordinary test run does.
        let mut world = World::new();
        let mut schedule = Schedule::default();
        schedule.add_systems((
            assign_player_looks,
            wear_looks,
            dress_chemists,
            tag_chemist_surfaces,
            attach_chemist_animation,
            follow_chemist,
        ));
        schedule.initialize(&mut world).unwrap();
    }

    #[test]
    fn a_chemist_wears_the_new_look_then_the_saved_one_then_a_roll() {
        let local = LocalAccount::default();
        let returning = AccountId::from_bytes([5; 16]);
        let stranger = AccountId::from_bytes([6; 16]);
        let chosen = CrewAppearance {
            species: CrewSpecies::Cairn,
            ..default()
        };
        let saved = CrewAppearance {
            species: CrewSpecies::Brine,
            ..default()
        };
        let mut looks = PlayerLooks::default();
        // The look just built beats the one this save had.
        looks.0.insert(local.id, saved);
        looks.0.insert(returning, saved);
        let mut app = App::new();
        app.insert_resource(local)
            .insert_resource(ChosenLook(Some(chosen)))
            .insert_resource(looks)
            .add_systems(Update, assign_player_looks);
        let host = app.world_mut().spawn(PlayerAccount(local.id)).id();
        let back = app.world_mut().spawn(PlayerAccount(returning)).id();
        let new = app.world_mut().spawn(PlayerAccount(stranger)).id();
        app.update();

        assert_eq!(app.world().get::<CrewAppearance>(host), Some(&chosen));
        assert_eq!(app.world().get::<CrewAppearance>(back), Some(&saved));
        let rolled = *app.world().get::<CrewAppearance>(new).unwrap();
        let looks = &app.world().resource::<PlayerLooks>().0;
        assert_eq!(looks[&local.id], chosen);
        assert_eq!(looks[&stranger], rolled, "a roll is remembered too");
        assert!(app.world().resource::<ChosenLook>().0.is_none(), "used once");
    }

    fn replicated_chemist(app: &mut App) -> Entity {
        app.world_mut()
            .spawn((
                Player,
                CrewAppearance::default(),
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(0.0, EYE_HEIGHT, 2.6),
            ))
            .id()
    }

    fn adopt(app: &mut App, chemist: Entity) {
        app.world_mut().write_message(YouAreChemist { chemist });
        app.world_mut()
            .run_system_cached(adopt_my_chemist)
            .expect("adopt should run");
    }

    #[test]
    fn a_client_can_drive_the_chemist_the_server_gave_it() {
        // The bug this pins made co-op unplayable while looking like it worked:
        // the client connected, was assigned a chemist and could turn its head,
        // but every system that walks, aims or uses anything filters on
        // components that only ever existed on the server's copy. Nothing
        // errored — the queries simply matched nothing.
        let mut app = App::new();
        app.add_message::<YouAreChemist>();
        let chemist = replicated_chemist(&mut app);

        adopt(&mut app, chemist);

        let world = app.world();
        assert!(
            world.get::<LocalPlayer>(chemist).is_some(),
            "the assigned chemist must be marked as ours"
        );
        assert!(
            world.get::<Look>(chemist).is_some(),
            "without Look the client cannot aim or send a yaw"
        );
        assert!(
            world.get::<InteractionMode>(chemist).is_some(),
            "without InteractionMode no panel can ever open"
        );
        assert!(
            world.get::<Focus>(chemist).is_some(),
            "without Focus the crosshair never resolves a target"
        );
    }

    #[test]
    fn a_joining_clients_move_reaches_the_host_and_replicates_back() {
        // Full headless host/join smoke: the client sends the real unreliable
        // movement message, the authority integrates it against walkable
        // floor, and the resulting Transform returns over replication.
        let mut server = App::new();
        let mut client = App::new();
        for app in [&mut server, &mut client] {
            app.add_plugins((
                MinimalPlugins,
                StatesPlugin,
                RepliconPlugins.set(ServerPlugin::new(PostUpdate)),
            ))
            .add_client_message::<MoveInput>(Channel::Unreliable)
            .replicate::<Player>()
            .replicate::<Transform>()
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                100,
            )));
        }
        server
            .insert_resource(lab::WalkableAreas::from_floor_plan())
            .add_systems(Update, (receive_move_input, apply_move_input).chain());
        server.finish();
        client.finish();
        server.connect_client(&mut client);

        let client_entity = **client.world().resource::<TestClientEntity>();
        let start = Vec3::new(lab::SPAWN_SPOT.x, EYE_HEIGHT, lab::SPAWN_SPOT.z);
        server.world_mut().spawn((
            Replicated,
            Player,
            Chemist {
                client: ClientId::Client(client_entity),
            },
            MoveIntent::default(),
            Look::default(),
            Body::default(),
            Bloodstream::default(),
            Transform::from_translation(start),
        ));

        server.update();
        server.exchange_with_client(&mut client);
        client.update();
        assert_eq!(
            client
                .world_mut()
                .query::<&Player>()
                .iter(client.world())
                .count(),
            1,
            "the joined client did not receive its chemist",
        );

        client.world_mut().write_message(MoveInput {
            direction: Vec2::X,
            yaw: 0.0,
            sprint: false,
        });
        client.update();
        server.exchange_with_client(&mut client);
        server.update();

        let authoritative = server
            .world_mut()
            .query_filtered::<&Transform, With<Player>>()
            .single(server.world())
            .expect("one authoritative chemist")
            .translation;
        assert!(
            authoritative.x > start.x + 0.1,
            "the host never applied the joining client's movement",
        );

        server.exchange_with_client(&mut client);
        client.update();
        let observed = client
            .world_mut()
            .query_filtered::<&Transform, With<Player>>()
            .single(client.world())
            .expect("one replicated chemist")
            .translation;
        assert!(
            observed.distance(authoritative) < 0.001,
            "the client did not receive the host's authoritative movement: {observed} vs {authoritative}",
        );
    }

    #[test]
    fn adopting_a_chemist_does_not_reset_where_they_are_looking() {
        // On a host the chemist is spawned locally and already has all three.
        // Re-inserting would snap the view back to centre the instant the
        // assignment message arrives.
        let mut app = App::new();
        app.add_message::<YouAreChemist>();
        let chemist = app
            .world_mut()
            .spawn((
                Player,
                Look {
                    yaw: 1.25,
                    pitch: -0.4,
                },
                InteractionMode::default(),
                Focus::default(),
            ))
            .id();

        adopt(&mut app, chemist);

        let look = app.world().get::<Look>(chemist).expect("Look survives");
        assert_eq!(look.yaw, 1.25);
        assert_eq!(look.pitch, -0.4);
    }

    #[test]
    fn sprinting_is_faster_but_never_outruns_being_hurt() {
        let healthy = Bloodstream::default();
        let upright = Body::default();

        let walk = walk_speed(&healthy, &upright, false);
        let sprint = walk_speed(&healthy, &upright, true);
        assert!(sprint > walk, "sprinting has to actually be faster");

        // A collapsed chemist is not going anywhere, however hard they hold
        // the key — the check that stops them is ahead of the multiplier.
        let mut down = Body::default();
        down.0.collapsed = true;
        assert_eq!(walk_speed(&healthy, &down, true), 0.0);
    }

    #[test]
    fn sprinting_stacks_with_a_stimulant_rather_than_replacing_it() {
        // The drug is a state you are in and the sprint is a thing you are
        // doing, so a sluggish sprinter is still slower than an unimpaired
        // walker — folding the two into one factor would lose that.
        let mut sluggish = Bloodstream::default();
        sluggish
            .0
            .add_status(chem_sim::StatusKind::Sluggish, 60.0, 1.0);
        let upright = Body::default();

        let clear_walk = walk_speed(&Bloodstream::default(), &upright, false);
        let sluggish_sprint = walk_speed(&sluggish, &upright, true);
        let sluggish_walk = walk_speed(&sluggish, &upright, false);

        assert!(sluggish_sprint > sluggish_walk);
        assert!(
            sluggish_sprint < clear_walk * SPRINT_MULTIPLIER,
            "the impairment has to still be felt while sprinting"
        );
    }

    #[test]
    fn player_speed_uses_the_shared_status_aggregate() {
        let mut chilled = Bloodstream::default();
        chilled
            .0
            .add_status(chem_sim::StatusKind::Chilled, 30.0, 1.0);
        let upright = Body::default();

        assert_eq!(
            walk_speed(&chilled, &upright, false),
            WALK_SPEED * chilled.0.movement_multiplier(),
        );
        assert!(
            walk_speed(&chilled, &upright, false)
                < walk_speed(&Bloodstream::default(), &upright, false),
            "chill must be mechanically felt, not only drawn",
        );
    }

    #[test]
    fn chemical_incapacitation_stops_an_upright_player() {
        let mut sedated = Bloodstream::default();
        sedated
            .0
            .add_status(chem_sim::StatusKind::Sedated, 30.0, 2.0);
        let upright = Body::default();

        assert!(
            !upright.0.collapsed,
            "this is chemical, not damage collapse"
        );
        assert!(sedated.0.incapacitated());
        assert_eq!(walk_speed(&sedated, &upright, true), 0.0);
    }

    #[test]
    fn letting_go_of_sprint_is_reported_even_while_still_walking() {
        // The send is deduplicated against the last command, so sprint has to
        // be part of that comparison — otherwise releasing Shift with W still
        // held would never reach the authority and the chemist would keep
        // running until they stopped for some other reason.
        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<Time>()
            .insert_resource(crate::settings::Settings::default())
            .add_message::<MoveInput>()
            .add_systems(Update, send_move_input);
        app.world_mut()
            .spawn((LocalPlayer, Look::default(), InteractionMode::default()));

        let bind = app.world().resource::<crate::settings::Settings>().bindings;
        let press = |app: &mut App, keys: &[KeyCode], pressed: bool| {
            let mut input = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            for key in keys {
                if pressed {
                    input.press(*key);
                } else {
                    input.release(*key);
                }
            }
        };

        press(&mut app, &[bind.forward, bind.sprint], true);
        app.update();
        press(&mut app, &[bind.sprint], false);
        app.update();

        let sent: Vec<bool> = app
            .world()
            .resource::<Messages<MoveInput>>()
            .iter_current_update_messages()
            .map(|input| input.sprint)
            .collect();
        assert_eq!(
            sent.last().copied(),
            Some(false),
            "releasing sprint has to go out even though the direction did not change"
        );
    }

    #[test]
    fn the_yaw_sent_to_the_server_is_whatever_look_holds_right_now() {
        // Yaw is server-authoritative: `apply_move_input` writes `look.yaw`
        // back from the last `MoveInput` the authority was told about. So this
        // system reporting a stale `Look` is not a one-frame latency problem,
        // it is the view being pinned — whatever it last reported is what the
        // authority keeps writing back, and the player cannot turn at all.
        //
        // The *ordering* that guarantees freshness is stated structurally, as
        // `send_move_input.after(mouse_look)` in the plugin. This pins the
        // other half: that what goes out is read from `Look` at send time and
        // never cached anywhere.
        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<Time>()
            .insert_resource(crate::settings::Settings::default())
            .add_message::<MoveInput>()
            .add_systems(Update, send_move_input);

        app.world_mut().spawn((
            LocalPlayer,
            Look {
                yaw: 1.25,
                pitch: 0.0,
            },
            InteractionMode::default(),
        ));
        app.update();

        let sent: Vec<f32> = app
            .world()
            .resource::<Messages<MoveInput>>()
            .iter_current_update_messages()
            .map(|input| input.yaw)
            .collect();
        assert_eq!(sent.last().copied(), Some(1.25));
    }

    #[test]
    fn observed_motion_plays_the_effect_gait_without_authority_move_intent() {
        let mut app = App::new();
        app.insert_resource(Time::<()>::default());
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(20));
        let (_, nodes) = AnimationGraph::from_clips(
            (0..CharacterAnimation::COUNT * 2).map(|_| Handle::<AnimationClip>::default()),
        );
        app.insert_resource(ChemistAssets::placeholder(
            Handle::default(),
            nodes.try_into().unwrap(),
        ))
        .add_systems(Update, drive_chemist_animation);
        let mut blood = Bloodstream::default();
        blood
            .0
            .add_status(chem_sim::StatusKind::Paranoid, 30.0, 1.0);
        let actor = app
            .world_mut()
            .spawn((Transform::default(), Body::default(), blood))
            .id();
        let visual = app
            .world_mut()
            .spawn((
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                ChemistAnimationController {
                    chemist: actor,
                    current: CharacterAnimation::Idle,
                    reaction: ReactionSelection::default(),
                    last_position: None,
                    last_velocity: Vec3::ZERO,
                    motion_hold: 0.0,
                },
            ))
            .id();
        app.update();
        assert_eq!(
            app.world()
                .get::<ChemistAnimationController>(visual)
                .unwrap()
                .current,
            CharacterAnimation::Suspicious
        );
        app.world_mut()
            .get_mut::<Transform>(actor)
            .unwrap()
            .translation
            .x = 0.2;
        app.update();
        assert_eq!(
            app.world()
                .get::<ChemistAnimationController>(visual)
                .unwrap()
                .current,
            CharacterAnimation::WalkSuspicious
        );
        assert_eq!(
            app.world().get::<Transform>(actor).unwrap().translation,
            Vec3::new(0.2, 0.0, 0.0)
        );
        assert_eq!(
            app.world().get::<PresentedSymptom>(actor).unwrap().0,
            Some(chem_sim::StatusKind::Paranoid)
        );
        let strong_node = app
            .world()
            .get::<AnimationTransitions>(visual)
            .unwrap()
            .get_main_animation()
            .unwrap();
        app.world_mut()
            .get_mut::<AnimationPlayer>(visual)
            .unwrap()
            .animation_mut(strong_node)
            .unwrap()
            .set_seek_time(0.73);
        let mut mild = Bloodstream::default();
        mild.0.add_status(chem_sim::StatusKind::Paranoid, 30.0, 0.6);
        app.world_mut().entity_mut(actor).insert(mild);
        app.update();
        let mild_node = app
            .world()
            .get::<AnimationTransitions>(visual)
            .unwrap()
            .get_main_animation()
            .unwrap();
        assert_ne!(mild_node, strong_node, "intensity changes the played clip");
        assert_eq!(
            app.world()
                .get::<AnimationPlayer>(visual)
                .unwrap()
                .animation(mild_node)
                .unwrap()
                .seek_time(),
            0.73,
            "strength crossfades preserve the current beat"
        );
        app.world_mut().get_mut::<Body>(actor).unwrap().0.collapsed = true;
        app.update();
        assert_eq!(
            app.world()
                .get::<ChemistAnimationController>(visual)
                .unwrap()
                .current,
            CharacterAnimation::Collapsed
        );
        assert_eq!(app.world().get::<PresentedSymptom>(actor).unwrap().0, None);
    }

    #[test]
    fn every_chemist_gets_a_body_and_only_yours_is_hidden() {
        // Two chemists sharing a lab have to be able to see each other, and
        // neither wants to be looking at the inside of their own head.
        let mut app = App::new();
        app.add_plugins(AssetPlugin::default())
            .init_asset::<Mesh>()
            .init_asset::<StandardMaterial>()
            .init_asset::<WorldAsset>()
            .init_asset::<AnimationGraph>()
            .add_message::<YouAreChemist>()
            // Driven as a real schedule rather than one-shot calls: these key
            // off `Added` and message readers, both of which are relative to a
            // system's own last run.
            .add_systems(
                Update,
                (dress_chemists, adopt_my_chemist, hide_own_body).chain(),
            );
        let (graph, nodes) = AnimationGraph::from_clips(std::array::from_fn::<
            Handle<AnimationClip>,
            { CharacterAnimation::COUNT * 2 },
            _,
        >(|_| Handle::default()));
        let animation_graph = app
            .world_mut()
            .resource_mut::<Assets<AnimationGraph>>()
            .add(graph);
        app.insert_resource(ChemistAssets::placeholder(
            animation_graph,
            nodes.try_into().unwrap(),
        ));

        let me = replicated_chemist(&mut app);
        let them = replicated_chemist(&mut app);
        app.world_mut().write_message(YouAreChemist { chemist: me });
        app.update();

        let mut parts = app.world_mut().query::<(&ChemistBody, &Visibility)>();
        let seen: Vec<(Entity, Visibility)> = parts
            .iter(app.world())
            .map(|(part, visibility)| (part.chemist, *visibility))
            .collect();

        assert_eq!(seen.len(), 2, "one imported character visual each");
        // A replicated chemist has no `Visibility` of its own, and body parts
        // parented to one that lacks it are never drawn. Bevy reports this as
        // a B0004 warning at runtime rather than an error, so nothing else
        // would fail if it regressed.
        for chemist in [me, them] {
            assert!(
                app.world().get::<Visibility>(chemist).is_some(),
                "a chemist must be able to propagate visibility to their body"
            );
        }
        assert!(
            seen.iter()
                .filter(|(chemist, _)| *chemist == them)
                .all(|(_, visibility)| *visibility == Visibility::Inherited),
            "the other chemist must be visible, or co-op is a lab full of ghosts"
        );
        assert!(
            seen.iter()
                .filter(|(chemist, _)| *chemist == me)
                .all(|(_, visibility)| *visibility == Visibility::Hidden),
            "your own body would sit over your own camera"
        );
    }

    // -- movement: once per frame, not once per packet -------------------

    fn move_app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            // Seeded from the const floor plan rather than left empty, so these
            // walk against the same containment the real game uses. Empty areas
            // are a no-op, which would quietly stop testing it at all.
            .insert_resource(lab::WalkableAreas::from_floor_plan())
            .add_message::<FromClient<MoveInput>>()
            .add_systems(Update, (receive_move_input, apply_move_input).chain());
        app
    }

    fn moving_chemist(app: &mut App, client: ClientId) -> Entity {
        app.world_mut()
            .spawn((
                Chemist { client },
                MoveIntent::default(),
                Look::default(),
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(lab::SPAWN_SPOT.x, EYE_HEIGHT, lab::SPAWN_SPOT.z),
            ))
            .id()
    }

    fn send_input(app: &mut App, client: ClientId, direction: Vec2) {
        app.world_mut().write_message(FromClient {
            client_id: client,
            message: MoveInput {
                direction,
                yaw: 0.0,
                sprint: false,
            },
        });
    }

    fn tick(app: &mut App, seconds: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(seconds));
        app.update();
    }

    #[test]
    fn a_dropped_move_packet_does_not_stall_the_chemist() {
        // The bug this pins: movement used to be applied once per received
        // `MoveInput` message rather than once per server frame. `MoveInput`
        // rides an unreliable channel, so a frame that receives none — the
        // ordinary cost of one dropped packet on a lossy link — used to
        // freeze that chemist in place until the next packet landed, which
        // is what made the joining chemist visibly stall and lag the host.
        let mut app = move_app();
        let client_entity = app.world_mut().spawn_empty().id();
        let client = ClientId::Client(client_entity);
        let chemist = moving_chemist(&mut app, client);

        send_input(&mut app, client, Vec2::new(0.0, -1.0));
        tick(&mut app, 0.1);
        let after_first = app.world().get::<Transform>(chemist).unwrap().translation;
        assert_ne!(
            after_first.z, 0.0,
            "the first frame should move the chemist"
        );

        // No new `MoveInput` this frame — exactly what a dropped packet
        // looks like from the server's side.
        tick(&mut app, 0.1);
        let after_second = app.world().get::<Transform>(chemist).unwrap().translation;
        assert_ne!(
            after_second, after_first,
            "a missing packet must not freeze the chemist in place"
        );
    }

    #[test]
    fn a_burst_of_queued_packets_does_not_double_the_step() {
        // The other half of the same bug: two messages queued in one server
        // frame — the ordinary result of jitter delivering a small backlog
        // at once — used to move the chemist twice, once per message,
        // instead of once for the frame elapsed.
        let mut solo = move_app();
        let solo_client = ClientId::Client(solo.world_mut().spawn_empty().id());
        let solo_chemist = moving_chemist(&mut solo, solo_client);
        send_input(&mut solo, solo_client, Vec2::new(0.0, -1.0));
        tick(&mut solo, 0.1);
        let single_step = solo
            .world()
            .get::<Transform>(solo_chemist)
            .unwrap()
            .translation;

        let mut bursty = move_app();
        let bursty_client = ClientId::Client(bursty.world_mut().spawn_empty().id());
        let bursty_chemist = moving_chemist(&mut bursty, bursty_client);
        send_input(&mut bursty, bursty_client, Vec2::new(0.0, -1.0));
        send_input(&mut bursty, bursty_client, Vec2::new(0.0, -1.0));
        tick(&mut bursty, 0.1);
        let bursty_step = bursty
            .world()
            .get::<Transform>(bursty_chemist)
            .unwrap()
            .translation;

        assert_eq!(
            bursty_step, single_step,
            "a frame that receives two queued messages must move the chemist \
             once, not twice"
        );
    }

    // -- movement against the real map's geometry ----------------------------

    /// An app whose walls and floor plan are the *authored* `lab.map`, not the
    /// const floor plan `move_app` uses — the only way to catch a chemist
    /// getting physically stuck on real collision geometry, since an empty
    /// solids query can never disagree with itself.
    fn map_app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .insert_resource(lab::tb_map::authored_walkable_areas())
            .add_systems(Update, apply_move_input);
        for (center, half_extents) in lab::tb_map::authored_solid_colliders() {
            app.world_mut()
                .spawn((Transform::from_translation(center), Solid { half_extents }));
        }
        app
    }

    fn walking_chemist(app: &mut App, at: Vec3, direction: Vec2) -> Entity {
        app.world_mut()
            .spawn((
                Chemist {
                    client: ClientId::Server,
                },
                MoveIntent {
                    direction,
                    yaw: 0.0,
                    sprint: false,
                },
                Look::default(),
                Body::default(),
                Bloodstream::default(),
                Transform::from_translation(at),
            ))
            .id()
    }

    /// Walks a chemist for `seconds` of simulated time in fixed sub-steps,
    /// returning their final `Transform::translation`.
    fn walk(app: &mut App, chemist: Entity, seconds: f32) -> Vec3 {
        let steps = (seconds / 0.05).round() as u32;
        for i in 0..steps {
            tick(app, 0.05);
            if std::env::var("WALK_TRACE").is_ok() {
                let t = app.world().get::<Transform>(chemist).unwrap().translation;
                eprintln!("step {i}: {t}");
            }
        }
        app.world().get::<Transform>(chemist).unwrap().translation
    }

    #[test]
    fn a_chemist_can_walk_up_every_maintenance_stair() {
        // The other direction. Walking down only has to keep finding a lower
        // surface; walking up has to *enter* the stair from the lower deck and
        // then leave it onto the landing at the top, and either transition can
        // strand a body that the descent handles fine.
        const GROUND_FLOOR: f32 = 0.0;
        for (name, start, direction) in [
            (
                "north",
                Vec3::new(-40.1, -3.6 + EYE_HEIGHT, 1.0),
                Vec2::new(0.0, -1.0),
            ),
            (
                "south",
                Vec3::new(-40.1, -3.6 + EYE_HEIGHT, 41.0),
                Vec2::new(0.0, 1.0),
            ),
            (
                "west",
                Vec3::new(-100.0, -3.6 + EYE_HEIGHT, 30.0),
                Vec2::new(-1.0, 0.0),
            ),
            (
                "east",
                Vec3::new(4.0, -3.6 + EYE_HEIGHT, 30.0),
                Vec2::new(1.0, 0.0),
            ),
        ] {
            let mut app = map_app();
            let chemist = walking_chemist(&mut app, start, direction);
            let end = walk(&mut app, chemist, 10.0);
            let floor_y = end.y - EYE_HEIGHT;
            assert!(
                (floor_y - GROUND_FLOOR).abs() < 0.6,
                "{name} stair: chemist ended standing at floor height {floor_y} \
                 after walking up from {start}, expected to reach the ground floor \
                 near {GROUND_FLOOR}",
            );
        }
    }

    #[test]
    fn a_chemist_can_walk_down_every_maintenance_stair() {
        // The bug this pins lived in `WalkableAreas::contain_on_surface`: its
        // "nearest candidate wins" region pick compared full 3D distance,
        // including height, to decide which walkable region a body is in.
        // Partway down a slope a flat neighbour (a landing, or a stray flat
        // tile) always offers a *smaller* distance than the slope's own,
        // correctly-changing candidate, simply because holding height
        // constant costs nothing and following the slope does — so the flat
        // region won every frame and pinned a descending body at its entry
        // height forever. Neither `every_brush_encloses_a_volume` nor
        // `physical_walls_match_walkable_routes_and_airlock_gaps` can see
        // this — both reason about brushes in isolation from a moving body's
        // height. Only actually walking a body down each stair can.
        const LOWER_DECK_FLOOR: f32 = -3.6;
        for (name, start, direction) in [
            (
                "north",
                Vec3::new(-40.1, EYE_HEIGHT, -10.0),
                Vec2::new(0.0, 1.0),
            ),
            (
                "south",
                Vec3::new(-40.1, EYE_HEIGHT, 53.0),
                Vec2::new(0.0, -1.0),
            ),
            (
                "west",
                Vec3::new(-111.0, EYE_HEIGHT, 30.0),
                Vec2::new(1.0, 0.0),
            ),
            (
                "east",
                Vec3::new(15.0, EYE_HEIGHT, 30.0),
                Vec2::new(-1.0, 0.0),
            ),
        ] {
            let mut app = map_app();
            let chemist = walking_chemist(&mut app, start, direction);
            let end = walk(&mut app, chemist, 8.0);
            let floor_y = end.y - EYE_HEIGHT;
            assert!(
                (floor_y - LOWER_DECK_FLOOR).abs() < 0.2,
                "{name} stair: chemist ended standing at floor height {floor_y} \
                 after walking from {start}, expected to reach the lower deck \
                 near {LOWER_DECK_FLOOR}",
            );
        }
    }

    // -- client-side prediction ---------------------------------------------

    fn predict_app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<crate::settings::Settings>()
            .insert_resource(lab::WalkableAreas::from_floor_plan())
            .add_systems(Update, predict_local_movement);
        app
    }

    #[test]
    fn fractional_controller_intent_matches_prediction_and_keeps_resend_cadence() {
        let mut app = predict_app();
        app.init_resource::<crate::local_input::LocalInputFrame>()
            .add_message::<MoveInput>()
            .add_systems(Update, send_move_input);
        let chemist = local_chemist(&mut app);
        tick(&mut app, 0.0);
        app.world_mut()
            .resource_mut::<crate::local_input::LocalInputFrame>()
            .movement = Vec2::new(0.0, -0.4);
        let before = app.world().get::<Predicted>(chemist).unwrap().translation;
        tick(&mut app, 0.02);
        let direction = app
            .world()
            .resource::<Messages<MoveInput>>()
            .iter_current_update_messages()
            .last()
            .unwrap()
            .direction;
        assert_eq!(direction, Vec2::new(0.0, -0.4));
        let after = app.world().get::<Predicted>(chemist).unwrap().translation;
        assert!((after.z - before.z - direction.y * WALK_SPEED * 0.02).abs() < 0.001);
        // Drain so an old message cannot be mistaken for a resend.
        app.world_mut()
            .resource_mut::<Messages<MoveInput>>()
            .clear();
        tick(&mut app, 0.02);
        assert_eq!(app.world().resource::<Messages<MoveInput>>().len(), 0);
        tick(&mut app, MOVE_INPUT_RESEND_SECONDS);
        assert_eq!(app.world().resource::<Messages<MoveInput>>().len(), 1);
    }

    fn local_chemist(app: &mut App) -> Entity {
        app.world_mut()
            .spawn((
                LocalPlayer,
                Look::default(),
                InteractionMode::default(),
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(lab::SPAWN_SPOT.x, EYE_HEIGHT, lab::SPAWN_SPOT.z),
            ))
            .id()
    }

    #[test]
    fn predicted_movement_advances_the_same_frame_the_key_is_pressed() {
        // The whole point of prediction: a client's own movement must not sit
        // waiting on a round trip through the server before it shows up.
        let mut app = predict_app();
        let chemist = local_chemist(&mut app);

        // Seeds `Predicted` from the starting `Transform` — nothing has moved
        // yet, there is simply no prediction to read until this runs once.
        tick(&mut app, 0.1);
        assert!(
            app.world().get::<Predicted>(chemist).is_some(),
            "the first tick must seed Predicted from the starting Transform"
        );

        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyW);
        tick(&mut app, 0.1);

        let predicted = app.world().get::<Predicted>(chemist).unwrap();
        assert_ne!(
            predicted.translation.z,
            lab::SPAWN_SPOT.z,
            "holding forward must move the prediction immediately — no \
             server round trip belongs anywhere in this loop"
        );
    }

    #[test]
    fn a_fresh_authoritative_transform_rebases_the_prediction() {
        // Reconciliation is a hard rebase, not a blend — see
        // `predict_local_movement`'s own doc comment. Whatever the server's
        // replicated `Transform` says must win the instant it changes.
        let mut app = predict_app();
        let chemist = local_chemist(&mut app);
        tick(&mut app, 0.1);

        let elsewhere = Vec3::new(lab::SPAWN_SPOT.x + 3.0, EYE_HEIGHT, lab::SPAWN_SPOT.z + 3.0);
        app.world_mut()
            .get_mut::<Transform>(chemist)
            .unwrap()
            .translation = elsewhere;
        tick(&mut app, 0.1);

        let predicted = app.world().get::<Predicted>(chemist).unwrap();
        assert_eq!(
            predicted.translation, elsewhere,
            "a changed authoritative Transform must replace the prediction's \
             baseline, exactly as an incoming replication write would"
        );
    }

    // -- disconnect --------------------------------------------------------

    #[test]
    fn a_disconnected_chemist_enters_reconnect_grace() {
        let mut app = App::new();
        app.add_systems(Update, despawn_leaving_chemists);

        let client_entity = app.world_mut().spawn(ConnectedClient { max_size: 0 }).id();
        let client = ClientId::Client(client_entity);
        let chemist = app
            .world_mut()
            .spawn((
                Player,
                PlayerAccount(AccountId::from_bytes([3; 16])),
                Chemist { client },
                MoveIntent::default(),
            ))
            .id();

        app.world_mut().despawn(client_entity);
        app.update();

        assert!(
            app.world().get_entity(chemist).is_ok(),
            "the body and its inventory must survive a brief network drop"
        );
        assert!(app.world().get::<Chemist>(chemist).is_none());
        assert!(app.world().get::<ReconnectGrace>(chemist).is_some());
    }

    #[test]
    fn the_same_account_reclaims_its_dormant_chemist() {
        let account = AccountId::from_bytes([4; 16]);
        let mut app = App::new();
        app.add_message::<ToClients<YouAreChemist>>()
            .add_systems(Update, spawn_joining_chemists);
        let dormant = app
            .world_mut()
            .spawn((
                Player,
                PlayerAccount(account),
                ReconnectGrace(Timer::from_seconds(30.0, TimerMode::Once)),
            ))
            .id();
        let connection = app.world_mut().spawn(ConnectedAccount(account)).id();

        app.update();

        assert_eq!(
            app.world().get::<Chemist>(dormant).unwrap().client,
            ClientId::Client(connection)
        );
        assert!(app.world().get::<ReconnectGrace>(dormant).is_none());
        let mut players = app.world_mut().query_filtered::<Entity, With<Player>>();
        assert_eq!(players.iter(app.world()).count(), 1);
    }
}
