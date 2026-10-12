//! The chemist hitting back: a bare-handed punch, or a swing with a held
//! [`MeleeWeapon`].
//!
//! Nothing new on the wire to ask for it. Left click (or `F`) already sends
//! `ApplyHeldRequested` at whatever the crosshair is on, and with an empty
//! hand every other reader drops it — so this is one more independent reader,
//! exactly as `rogue_security::handle_deterrent_use` and
//! `machines::handle_overclock_use` are, claiming the empty hand and a held
//! weapon and nothing else.

use std::collections::HashMap;

use bevy::prelude::*;
use bevy_replicon::prelude::*;
use chem_sim::{Damage, DamageKind, StatusKind, Units};
use serde::{Deserialize, Serialize};

use crate::audio::{EmitWorldSfx, Sfx};
use crate::body::{ApplyHeldRequested, Bloodstream, Body};
use crate::containers::{item_in_hand, InventorySlot};
use crate::hazards::{HazardFelt, HazardKind};
use crate::lab::{DeliveryStation, Solid};
use crate::machines::chemist_entity;
use crate::player::Chemist;
use crate::stagecraft::{ActionCue, ActionKind};

/// One kind of blow.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Swing {
    /// Brute damage per hit.
    pub brute: i32,
    /// Seconds before the same chemist can land another.
    pub every: f32,
    /// Root-to-root distance, before `interaction`'s collider allowance.
    pub reach: f32,
}

/// A blow at least this heavy (the wrench, the axe) also concusses.
const CONCUSSING_BLOW: i32 = 8;

/// Bare hands. Tuned so fists alone narrowly lose a straight fight with the
/// showdown's Assailant (12 brute every 3s, `station.arc.ron`): about 26s to
/// put it down against 24s to be put down. A weapon, or a chemical that keeps
/// you standing, is what tips it. First-pass numbers, not playtested.
pub(crate) const FISTS: Swing = Swing {
    brute: 3,
    every: 0.8,
    reach: 1.5,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MeleeKind {
    Wrench,
    Baton,
    Staff,
    Axe,
}

impl MeleeKind {
    pub fn label(self) -> &'static str {
        match self {
            MeleeKind::Wrench => "Wrench",
            MeleeKind::Baton => "Security baton",
            MeleeKind::Staff => "Defensive staff",
            MeleeKind::Axe => "Emergency axe",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            MeleeKind::Wrench => "Heavy steel. Slow to swing, and it lands hard.",
            MeleeKind::Baton => "Light and quick, with a little more reach than a fist.",
            MeleeKind::Staff => "Long reach. Low damage, but a hit briefly interrupts attacks so you can retreat or change hands.",
            MeleeKind::Axe => "Heavy cutting head. High damage and good reach, followed by a long recovery. Cleaner still opens Blob tissue first.",
        }
    }

    /// Both weapons win the Assailant fight `FISTS` narrowly loses, in about
    /// fifteen seconds; they differ in rhythm and reach, not in damage over
    /// time.
    pub(crate) fn swing(self) -> Swing {
        match self {
            MeleeKind::Wrench => Swing {
                brute: 8,
                every: 1.2,
                reach: 1.5,
            },
            MeleeKind::Baton => Swing {
                brute: 4,
                every: 0.6,
                reach: 1.8,
            },
            MeleeKind::Staff => Swing {
                brute: 3,
                every: 1.3,
                reach: 2.4,
            },
            MeleeKind::Axe => Swing {
                brute: 14,
                every: 1.9,
                reach: 2.0,
            },
        }
    }

    fn size(self) -> Vec3 {
        match self {
            MeleeKind::Wrench => Vec3::new(0.06, 0.025, 0.28),
            MeleeKind::Baton => Vec3::new(0.045, 0.045, 0.48),
            MeleeKind::Staff => Vec3::new(0.05, 0.05, 0.84),
            MeleeKind::Axe => Vec3::new(0.24, 0.05, 0.60),
        }
    }

    /// How far along its length the head sits past the fist, so a held
    /// weapon is gripped near one end rather than through its middle.
    pub(crate) fn reach_past_grip(self) -> f32 {
        self.size().z * 0.35
    }

    fn model(self) -> &'static str {
        match self {
            MeleeKind::Wrench => "3dassets/glb/tool_wrench.glb",
            // Already painted as a gunmetal baton with a grip band.
            MeleeKind::Baton => "3dassets/glb/tool_baton.glb",
            MeleeKind::Staff => "3dassets/glb/tool_staff.glb",
            MeleeKind::Axe => "3dassets/glb/tool_axe.glb",
        }
    }
}

/// A held weapon. Composes with `HeldBy` without being a `Container`, the
/// same as `rogue_security::Deterrent` and `machines::Overclock`.
#[derive(Component, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct MeleeWeapon(pub MeleeKind);

/// A chemist hit someone who was not already fighting them. Authority-local;
/// `chem_world::respond_to_unwanted_exposure` gives it the same consequences
/// a bad dose has.
#[derive(Message, Clone, Copy, Debug)]
pub struct Assaulted {
    pub actor: Entity,
    pub target: Entity,
    pub armed: bool,
}

/// Object hits share the ordinary validated swing, without making either
/// station fixture pretend to be a living Body.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ObjectHitTargets<'w, 's> {
    blob_sites: Query<'w, 's, &'static crate::blob::BlobSite>,
    blob_hits: Option<ResMut<'w, Messages<crate::blob::BlobHit>>>,
    ai_devices: Query<'w, 's, &'static crate::rogue_ai::AiDevice>,
    ai_hits: Option<ResMut<'w, Messages<crate::rogue_ai::AiHit>>>,
    tissue: Query<'w, 's, (), With<crate::changeling::ChangelingTissue>>,
    tissue_hits: Option<ResMut<'w, Messages<crate::changeling::TissueHit>>>,
}

/// Lands one blow per click, off cooldown, on a standing body in reach.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn handle_melee(
    mut commands: Commands,
    time: Res<Time>,
    mut requests: MessageReader<FromClient<ApplyHeldRequested>>,
    chemists: Query<(Entity, &Chemist)>,
    transforms: Query<&Transform>,
    solids: Query<(&Transform, &Solid)>,
    inventory: Query<(Entity, &InventorySlot)>,
    weapons: Query<&MeleeWeapon>,
    mut object_hits: ObjectHitTargets,
    mut bodies: Query<(
        &mut Body,
        Option<&mut Bloodstream>,
        Has<super::Pursuit>,
        Has<crate::showdown::Assailant>,
        Has<crate::cult::Cultist>,
        Option<&super::InterventionGrounds>,
    )>,
    // Server-only and unsaved: the elapsed time each chemist may swing again.
    mut next_swing: Local<HashMap<Entity, f32>>,
    recovering: Query<(), With<super::ImpactRecovery>>,
    mut assaults: MessageWriter<Assaulted>,
    mut felt: MessageWriter<ToClients<HazardFelt>>,
    mut sounds: Option<ResMut<Messages<EmitWorldSfx>>>,
) {
    let now = time.elapsed_secs();
    for request in requests.read() {
        if request.spray_payload.is_some() {
            continue;
        }
        let Some(player) = chemist_entity(&chemists, request.client_id) else {
            continue;
        };
        let Some(target) = request.target.filter(|target| *target != player) else {
            continue;
        };
        let held = item_in_hand(player, request.hand, &inventory);
        let swing = match held {
            None => FISTS,
            Some(item) => match weapons.get(item) {
                Ok(weapon) => weapon.0.swing(),
                // A beaker, a syringe, a coil: someone else's click.
                Err(_) => continue,
            },
        };
        if recovering.contains(player) {
            continue;
        }
        let gesture =
            if held.is_some_and(|item| weapons.get(item).is_ok_and(|w| w.0 != MeleeKind::Staff)) {
                ActionKind::Swing
            } else {
                ActionKind::Punch
            }
            .with_hand(request.hand);
        // Pax is what stops hostile NPCs swinging; it stops you too.
        if bodies.get(player).is_ok_and(|(body, blood, ..)| {
            body.0.collapsed
                || blood.is_some_and(|blood| {
                    blood.0.incapacitated() || blood.0.status(StatusKind::Pacified).intensity > 0.0
                })
        }) {
            continue;
        }
        // Stimulated, you swing faster; sedated, slower.
        let tempo = super::combat_tempo(bodies.get(player).ok().and_then(|(_, blood, ..)| blood));
        if next_swing.get(&player).is_some_and(|at| now < *at) {
            continue;
        }
        let (Ok(from), Ok(target_at)) = (transforms.get(player), transforms.get(target)) else {
            continue;
        };
        let from = from.translation;
        // Blob tissue is measured to its drawn surface, not its marker.
        let to = match object_hits.blob_sites.get(target) {
            Ok(site) => crate::blob::tissue_point(site, target_at, from),
            Err(_) => target_at.translation,
        };
        if !crate::interaction::authority_target_in_reach(from, to, swing.reach)
            || solids.iter().any(|(transform, solid)| {
                crate::interaction::authority_segment_blocked(
                    from,
                    to,
                    transform.translation,
                    solid.half_extents,
                )
            })
        {
            continue;
        }
        if object_hits.tissue.contains(target) {
            next_swing.insert(player, now + swing.every / tempo);
            if let Some(hits) = object_hits.tissue_hits.as_mut() {
                hits.write(crate::changeling::TissueHit { target });
            }
            crate::stagecraft::action(
                &mut commands,
                ActionCue {
                    actor: player,
                    item: held,
                    kind: gesture,
                    target: to,
                },
            );
            continue;
        }
        if object_hits.blob_sites.get(target).is_ok() {
            next_swing.insert(player, now + swing.every / tempo);
            if let Some(hits) = object_hits.blob_hits.as_mut() {
                hits.write(crate::blob::BlobHit {
                    target,
                    direction: (to - from).normalize_or_zero(),
                });
            }
            crate::stagecraft::action(
                &mut commands,
                ActionCue {
                    actor: player,
                    item: held,
                    kind: gesture,
                    target: to,
                },
            );
            continue;
        }
        if object_hits
            .ai_devices
            .get(target)
            .is_ok_and(|device| device.role == crate::rogue_ai::DeviceRole::Core)
        {
            next_swing.insert(player, now + swing.every / tempo);
            if let Some(hits) = object_hits.ai_hits.as_mut() {
                hits.write(crate::rogue_ai::AiHit {
                    target,
                    armed: held.is_some(),
                });
            }
            crate::stagecraft::action(
                &mut commands,
                ActionCue {
                    actor: player,
                    item: held,
                    kind: gesture,
                    target: to,
                },
            );
            continue;
        }
        let Ok((mut body, blood, pursuing, assailant, cultist, grounds)) = bodies.get_mut(target)
        else {
            continue;
        };
        // Same rule `run_pursuers` keeps: nobody on the floor is a target.
        if body.0.collapsed {
            continue;
        }

        next_swing.insert(player, now + swing.every / tempo);
        body.0
            .apply(Damage::of(DamageKind::Brute, Units::whole(swing.brute)));
        if let Some(mut blood) = blood {
            // Standing, checked above; stabilizers still raise the bar.
            blood.0.reconcile_collapse(&mut body.0, false);
            if swing.brute >= CONCUSSING_BLOW {
                blood.0.concuss();
            }
        }

        if held.is_some_and(|item| {
            weapons
                .get(item)
                .is_ok_and(|weapon| weapon.0 == MeleeKind::Staff)
        }) {
            commands
                .entity(target)
                .insert(super::ImpactRecovery { remaining: 0.65 });
        }
        // Everyone else sees the body swing; you see the viewmodel's take.
        crate::stagecraft::action(
            &mut commands,
            ActionCue {
                actor: player,
                item: held,
                kind: gesture,
                target: to,
            },
        );
        crate::stagecraft::action(
            &mut commands,
            ActionCue {
                actor: target,
                item: None,
                kind: ActionKind::Stagger,
                target: from,
            },
        );
        if let Some(sounds) = &mut sounds {
            sounds.write(EmitWorldSfx::new(Sfx::AssaultImpact, to));
        }
        if let Ok((_, chemist)) = chemists.get(target) {
            felt.write(ToClients {
                targets: SendTargets::Single(chemist.client),
                message: HazardFelt {
                    kind: HazardKind::Assault,
                    strength: 0.6,
                    from: Some(from),
                },
            });
        }
        if !(pursuing || assailant || cultist || super::force_permitted(grounds)) {
            assaults.write(Assaulted {
                actor: player,
                target,
                armed: held.is_some(),
            });
        }
    }
}

/// A bought weapon, on the counter — the melee counterpart of
/// `shift::spawn_purchased_item`. `sideways` keeps two purchases apart.
pub fn spawn_melee_weapon(
    commands: &mut Commands,
    kind: MeleeKind,
    station: DeliveryStation,
    sideways: f32,
) {
    commands.spawn((
        MeleeWeapon(kind),
        Transform::from_translation(
            station.drop_position(crate::lab::COUNTER_TOP + kind.size().y * 0.5)
                - (station.transform.rotation * Vec3::X) * sideways,
        ),
        Replicated,
        crate::until_we_leave_the_lab(),
    ));
}

/// Builds the mesh wherever one appears: spawn on the authority, dress
/// everywhere.
pub(crate) fn dress_melee_weapons(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    added: Query<(Entity, &MeleeWeapon), Added<MeleeWeapon>>,
) {
    for (entity, weapon) in &added {
        commands.entity(entity).insert((
            crate::interaction::Interactable::new(weapon.0.label()),
            Visibility::Inherited,
        ));
        commands.spawn((
            crate::containers::ContainerVisual(entity),
            WorldAssetRoot(
                asset_server.load(GltfAssetLabel::Scene(0).from_asset(weapon.0.model())),
            ),
            Transform::default(),
            Visibility::Inherited,
            ChildOf(entity),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::containers::{CarrySlot, Hand};
    use std::time::Duration;

    fn melee_app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .add_message::<FromClient<ApplyHeldRequested>>()
            .add_message::<Assaulted>()
            .add_message::<ToClients<HazardFelt>>()
            .add_systems(Update, handle_melee);
        app
    }

    fn spawn_pair(app: &mut App, distance: f32) -> (Entity, Entity) {
        let chemist = app
            .world_mut()
            .spawn((
                Chemist {
                    client: ClientId::Server,
                },
                Body::default(),
                Bloodstream::default(),
                Transform::default(),
            ))
            .id();
        let crew = app
            .world_mut()
            .spawn((
                Body::default(),
                Bloodstream::default(),
                Transform::from_xyz(distance, 0.0, 0.0),
            ))
            .id();
        (chemist, crew)
    }

    fn swing_at(app: &mut App, target: Entity) {
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: ApplyHeldRequested {
                aim: None,
                spray_payload: None,
                hand: Hand::Right,
                target: Some(target),
                point: None,
            },
        });
        app.update();
    }

    fn wait(app: &mut App, seconds: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(seconds));
    }

    fn brute(app: &App, entity: Entity) -> Units {
        app.world().get::<Body>(entity).unwrap().0.total()
    }

    fn assaults(app: &mut App) -> usize {
        app.world_mut()
            .resource_mut::<Messages<Assaulted>>()
            .drain()
            .count()
    }

    #[test]
    fn an_empty_hand_punches_once_per_cooldown() {
        let mut app = melee_app();
        let (_, crew) = spawn_pair(&mut app, 1.0);

        swing_at(&mut app, crew);
        swing_at(&mut app, crew);
        assert_eq!(brute(&app, crew), Units::whole(FISTS.brute), "held click");
        assert_eq!(assaults(&mut app), 1, "an innocent bystander was hit");

        wait(&mut app, FISTS.every);
        swing_at(&mut app, crew);
        assert_eq!(brute(&app, crew), Units::whole(FISTS.brute * 2));
    }

    #[test]
    fn you_punch_with_the_hand_you_have_selected() {
        let mut app = melee_app();
        app.add_message::<ActionCue>();
        let (_, crew) = spawn_pair(&mut app, 1.0);
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Server,
            message: ApplyHeldRequested {
                aim: None,
                spray_payload: None,
                hand: Hand::Left,
                target: Some(crew),
                point: None,
            },
        });
        app.update();
        let kinds: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ActionCue>>()
            .drain()
            .map(|cue| cue.kind)
            .collect();
        assert!(kinds.contains(&ActionKind::PunchL), "{kinds:?}");
        assert!(!kinds.contains(&ActionKind::Punch));
    }

    #[test]
    fn stimulants_quicken_your_swing_and_sedatives_slow_it() {
        let dose = |kind: StatusKind, intensity: f32| {
            let mut app = melee_app();
            let (chemist, crew) = spawn_pair(&mut app, 1.0);
            app.world_mut()
                .get_mut::<Bloodstream>(chemist)
                .unwrap()
                .0
                .add_status(kind, 30.0, intensity);
            (app, crew)
        };

        // Hastened 2 is a 1.4x tempo: the 0.8s fist recovers in about 0.57s.
        let (mut app, crew) = dose(StatusKind::Hastened, 2.0);
        swing_at(&mut app, crew);
        wait(&mut app, 0.6);
        swing_at(&mut app, crew);
        assert_eq!(brute(&app, crew), Units::whole(FISTS.brute * 2));

        // Sedated 1 is a 0.7x tempo: a full ordinary cooldown is not enough.
        let (mut app, crew) = dose(StatusKind::Sedated, 1.0);
        swing_at(&mut app, crew);
        wait(&mut app, FISTS.every);
        swing_at(&mut app, crew);
        assert_eq!(brute(&app, crew), Units::whole(FISTS.brute));
    }

    #[test]
    fn a_held_weapon_swings_with_its_own_numbers_and_anything_else_does_not() {
        let mut app = melee_app();
        let (chemist, crew) = spawn_pair(&mut app, 1.0);
        let wrench = app
            .world_mut()
            .spawn((
                MeleeWeapon(MeleeKind::Wrench),
                InventorySlot {
                    owner: chemist,
                    slot: CarrySlot::Hand(Hand::Right),
                },
            ))
            .id();
        swing_at(&mut app, crew);
        assert_eq!(
            brute(&app, crew),
            Units::whole(MeleeKind::Wrench.swing().brute)
        );

        // A beaker in hand belongs to `body::handle_apply_held`.
        app.world_mut().entity_mut(wrench).remove::<MeleeWeapon>();
        wait(&mut app, 5.0);
        swing_at(&mut app, crew);
        assert_eq!(
            brute(&app, crew),
            Units::whole(MeleeKind::Wrench.swing().brute)
        );
    }

    #[test]
    fn staff_reaches_beyond_a_baton_and_interrupts_attackers_without_sedating_them() {
        let mut app = melee_app();
        let (chemist, crew) = spawn_pair(&mut app, 2.6);
        let weapon = app
            .world_mut()
            .spawn((
                MeleeWeapon(MeleeKind::Baton),
                InventorySlot {
                    owner: chemist,
                    slot: CarrySlot::Hand(Hand::Right),
                },
            ))
            .id();
        swing_at(&mut app, crew);
        assert_eq!(brute(&app, crew), Units::ZERO);
        app.world_mut().get_mut::<MeleeWeapon>(weapon).unwrap().0 = MeleeKind::Staff;
        swing_at(&mut app, crew);
        assert_eq!(brute(&app, crew), Units::whole(3));
        assert!(app
            .world()
            .get::<super::super::ImpactRecovery>(crew)
            .is_some());
        assert!(app.world().get::<Bloodstream>(crew).unwrap().0.is_empty());
        // An interrupted player cannot counterattack immediately either.
        app.world_mut()
            .entity_mut(chemist)
            .insert(super::super::ImpactRecovery { remaining: 0.65 });
        wait(&mut app, 2.0);
        swing_at(&mut app, crew);
        assert_eq!(brute(&app, crew), Units::whole(3));
    }

    #[test]
    fn axe_lands_a_heavy_blow_but_must_finish_its_long_recovery() {
        let mut app = melee_app();
        let (chemist, crew) = spawn_pair(&mut app, 1.9);
        app.world_mut().spawn((
            MeleeWeapon(MeleeKind::Axe),
            InventorySlot {
                owner: chemist,
                slot: CarrySlot::Hand(Hand::Right),
            },
        ));
        swing_at(&mut app, crew);
        wait(&mut app, 1.3);
        swing_at(&mut app, crew);
        assert_eq!(brute(&app, crew), Units::whole(14));
        wait(&mut app, 0.61);
        swing_at(&mut app, crew);
        assert_eq!(brute(&app, crew), Units::whole(28));
    }

    #[test]
    fn no_blow_lands_out_of_reach_through_a_wall_or_while_pacified() {
        let mut app = melee_app();
        let (_, far) = spawn_pair(&mut app, 4.0);
        swing_at(&mut app, far);
        assert_eq!(brute(&app, far), Units::ZERO, "out of reach");

        let mut app = melee_app();
        let (_, behind) = spawn_pair(&mut app, 1.2);
        app.world_mut().spawn((
            Transform::from_xyz(0.6, 0.0, 0.0),
            Solid {
                half_extents: Vec3::new(0.05, 2.0, 2.0),
            },
        ));
        swing_at(&mut app, behind);
        assert_eq!(brute(&app, behind), Units::ZERO, "through a wall");

        let mut app = melee_app();
        let (chemist, crew) = spawn_pair(&mut app, 1.0);
        app.world_mut()
            .get_mut::<Bloodstream>(chemist)
            .unwrap()
            .0
            .add_status(StatusKind::Pacified, 8.0, 1.0);
        swing_at(&mut app, crew);
        assert_eq!(brute(&app, crew), Units::ZERO, "pacified");
    }

    #[test]
    fn hitting_back_at_a_hunter_is_not_an_assault() {
        let mut app = melee_app();
        let (_, hunter) = spawn_pair(&mut app, 1.0);
        app.world_mut()
            .entity_mut(hunter)
            .insert(super::super::Pursuit::new(3.0, 3.0, 12));
        swing_at(&mut app, hunter);
        assert_eq!(brute(&app, hunter), Units::whole(FISTS.brute));
        assert_eq!(assaults(&mut app), 0);
    }
}
