//! The lab's mailbox, set in the wall between the lobby and the storeroom.
//!
//! Every delivery to the lab is posted here. Couriers walk to its lobby face
//! and post what they carry; a purchase that appears at once goes straight in.
//! The chemist opens it from the storeroom face and takes things out exactly
//! as from the locker — it is a [`MachineKind::Mailbox`], so the panel, the
//! claim and `machines::handle_take` all come with it.
//!
//! # Who may write
//!
//! Many writers share one box: couriers arriving, purchases from either
//! chemist's board, the glassware restock. So space is only ever taken through
//! [`Mail::reserve`], and nothing puts `Stored(mailbox)` on an item without a
//! reservation behind it. A reservation is visible to every later writer the
//! moment it is made, because room counts three things:
//!
//! - what is already `Stored` in the box;
//! - each courier's [`Parcel`], which lives exactly as long as the courier is
//!   carrying it, so a cancelled or despawned courier cannot leak space;
//! - [`MailClaims`], for what a writer asked for *this frame* — those items and
//!   parcels are deferred commands no query can see yet. Every writer takes it
//!   mutably, so Bevy runs them one at a time, and it is cleared in `First`,
//!   once everything it covered has been applied.
//!
//! Between that flush and the next `First` a claim is counted twice, which only
//! ever errs toward "full" for the rest of the frame.
//!
//! Space is counted in stacks (`containers::spaces`), so every one of those is
//! a list of what each item would stack as, not a number.
//!
//! Taking out needs no reservation. The chemist's side is guarded by the
//! machine claim like every other panel.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::containers::{spaces, stack_key_of, StackKey, StackParts, Stored};
use crate::machines::{Machine, MachineKind};

/// How many spaces the mailbox has, couriers on the way included. Matching
/// items share one, up to `containers::STACK_LIMIT`.
pub const MAILBOX_CAPACITY: usize = 12;

/// How far out from the lobby face a courier stands to post.
const POSTING_DISTANCE: f32 = 0.8;

/// How quickly the flag swings, in fractions of the way per second.
const FLAG_RATE: f32 = 6.0;

pub struct MailboxPlugin;

impl Plugin for MailboxPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MailClaims>()
            .add_server_message::<MailboxFull>(Channel::Ordered)
            .add_systems(First, clear_claims)
            .add_systems(
                Update,
                (find_flags, raise_flags)
                    .chain()
                    .run_if(in_state(crate::AppState::Playing)),
            );
    }
}

/// What each item reserved this frame stacks as; not yet visible to any query.
#[derive(Resource, Default)]
pub struct MailClaims(Vec<Option<StackKey>>);

fn clear_claims(mut claims: ResMut<MailClaims>) {
    claims.0.clear();
}

/// A courier on the way to the mailbox: what each item they carry stacks as.
///
/// Replicated so every peer's delivery window can list who is coming.
#[derive(Component, Clone, Debug, Serialize, Deserialize)]
pub struct Parcel {
    pub items: Vec<Option<StackKey>>,
    pub contents: String,
}

/// Sent to the chemist whose purchase did not fit.
#[derive(Message, Clone, Serialize, Deserialize)]
pub struct MailboxFull;

/// The one way to take space in the mailbox. See the module docs.
#[derive(SystemParam)]
pub struct Mail<'w, 's> {
    claims: ResMut<'w, MailClaims>,
    boxes: Query<'w, 's, (Entity, &'static Machine, &'static Transform)>,
    stored: Query<'w, 's, (Entity, &'static Stored)>,
    parcels: Query<'w, 's, &'static Parcel>,
    parts: StackParts<'w, 's>,
}

impl Mail<'_, '_> {
    // ponytail: one mailbox, one claim counter; key claims and parcels by box
    // if a second is ever mapped.
    fn mailbox(&self) -> Option<(Entity, &Transform)> {
        self.boxes
            .iter()
            .filter(|(_, machine, _)| machine.kind == MachineKind::Mailbox)
            .min_by_key(|(entity, ..)| *entity)
            .map(|(entity, _, transform)| (entity, transform))
    }

    /// Whether `incoming` fits on top of everything already in, on the way,
    /// claimed this frame, and `owed`: paid for, with no courier carrying it
    /// yet.
    pub fn fits(&self, incoming: &[Option<StackKey>], owed: &[Option<StackKey>]) -> bool {
        let Some((mailbox, _)) = self.mailbox() else {
            return false;
        };
        let held = self
            .stored
            .iter()
            .filter(|(_, in_box)| in_box.0 == mailbox)
            .map(|(item, _)| stack_key_of(&self.parts, item));
        let coming = self
            .parcels
            .iter()
            .flat_map(|parcel| parcel.items.iter().copied());
        let everything = held
            .chain(coming)
            .chain(self.claims.0.iter().copied())
            .chain(owed.iter().copied())
            .chain(incoming.iter().copied());
        spaces(everything) <= MAILBOX_CAPACITY
    }

    /// Claims room for `incoming`, or nothing if it does not all fit.
    pub fn reserve(
        &mut self,
        incoming: &[Option<StackKey>],
        owed: &[Option<StackKey>],
    ) -> Option<Entity> {
        if !self.fits(incoming, owed) {
            return None;
        }
        self.claims.0.extend_from_slice(incoming);
        self.mailbox().map(|(mailbox, _)| mailbox)
    }

    /// Reserves room and shuts `item` in it, for something that appears at
    /// once rather than being carried over. `key` is what it stacks as: the
    /// item was spawned this frame, so it cannot be read back yet. Returns
    /// whether it went in.
    pub fn post(&mut self, commands: &mut Commands, item: Entity, key: Option<StackKey>) -> bool {
        let Some(mailbox) = self.reserve(&[key], &[]) else {
            return false;
        };
        let at = self.mailbox().map_or(Vec3::ZERO, |(_, t)| t.translation);
        put_in(commands, item, mailbox, at);
        true
    }

    /// Where a courier stands to post: out from the face the chemist does not
    /// use.
    pub fn posting_spot(&self) -> Option<Vec3> {
        let (_, transform) = self.mailbox()?;
        let mut spot = transform.translation - transform.rotation * Vec3::Z * POSTING_DISTANCE;
        spot.y = 0.0;
        Some(spot)
    }

    /// The box a courier's [`Parcel`] is posted into, and where it stands.
    pub fn delivery_target(&self) -> Option<(Entity, Vec3)> {
        self.mailbox()
            .map(|(mailbox, transform)| (mailbox, transform.translation))
    }
}

/// Shuts an item in the box. Only for space already reserved: a courier's
/// [`Parcel`] or [`Mail::post`].
pub fn put_in(commands: &mut Commands, item: Entity, mailbox: Entity, at: Vec3) {
    commands
        .entity(item)
        .insert((Stored(mailbox), Transform::from_translation(at)));
}

/// The flag on the storeroom face: up while there is mail.
///
/// The node is `MCH_Mailbox__Flag` in `generate_mailbox.py`, exported hanging
/// down. Presentation only, on every peer: `Stored` replicates.
#[derive(Component)]
struct MailFlag {
    mailbox: Entity,
}

/// On a mailbox once its flag has been found.
#[derive(Component)]
struct FlagFound;

fn find_flags(
    mut commands: Commands,
    boxes: Query<(Entity, &Machine), Without<FlagFound>>,
    children: Query<&Children>,
    names: Query<&Name>,
) {
    for (mailbox, machine) in &boxes {
        if machine.kind != MachineKind::Mailbox {
            continue;
        }
        let Some(flag) = children.iter_descendants(mailbox).find(|part| {
            names
                .get(*part)
                .is_ok_and(|name| name.as_str().ends_with("__Flag"))
        }) else {
            continue;
        };
        commands.entity(flag).insert(MailFlag { mailbox });
        commands.entity(mailbox).insert(FlagFound);
    }
}

fn raise_flags(
    time: Res<Time>,
    stored: Query<&Stored>,
    mut flags: Query<(&MailFlag, &mut Transform)>,
) {
    for (flag, mut transform) in &mut flags {
        let mail = stored.iter().any(|in_box| in_box.0 == flag.mailbox);
        let target = if mail {
            Quat::IDENTITY
        } else {
            Quat::from_rotation_x(std::f32::consts::PI)
        };
        transform.rotation = transform
            .rotation
            .slerp(target, (time.delta_secs() * FLAG_RATE).min(1.0));
    }
}

/// Whether `at` is on the chemist's side of a machine worked from one face
/// only, rooted at `mailbox`: this mailbox, or a supply intake whose
/// department collects from behind the wall (`machines::from_behind`).
pub fn on_chemist_side(mailbox: &Transform, at: Vec3) -> bool {
    (at - mailbox.translation).dot(mailbox.rotation * Vec3::Z) > 0.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    fn world_with_box() -> (World, Entity) {
        let mut world = World::new();
        world.init_resource::<MailClaims>();
        let mailbox = world
            .spawn((Machine::new(MachineKind::Mailbox), Transform::default()))
            .id();
        (world, mailbox)
    }

    const LOOSE: Option<StackKey> = None;

    #[test]
    fn two_writers_in_one_frame_cannot_overfill_the_box() {
        let (mut world, mailbox) = world_with_box();
        for _ in 0..MAILBOX_CAPACITY - 3 {
            world.spawn(Stored(mailbox));
        }
        world.spawn(Parcel {
            items: vec![LOOSE],
            contents: String::new(),
        });
        // Two writers, each seeing two free spaces through queries alone.
        // Neither's posting is visible to the other: both are deferred.
        let first = world
            .run_system_once(|mut mail: Mail| mail.reserve(&[LOOSE, LOOSE], &[]))
            .unwrap();
        let second = world
            .run_system_once(|mut mail: Mail| mail.reserve(&[LOOSE], &[]))
            .unwrap();
        assert_eq!(first, Some(mailbox));
        assert_eq!(second, None, "the first writer's claim was not seen");

        world.run_system_once(clear_claims).unwrap();
        assert!(
            world
                .run_system_once(|mail: Mail| mail.fits(&[LOOSE, LOOSE], &[]))
                .unwrap(),
            "a claim must not outlive the frame it covered"
        );
    }

    #[test]
    fn owed_purchases_count_against_room() {
        let (mut world, _) = world_with_box();
        let owed = vec![LOOSE; MAILBOX_CAPACITY - 1];
        let fits = world
            .run_system_once(move |mail: Mail| {
                (
                    mail.fits(&[LOOSE], &owed),
                    mail.fits(&[LOOSE, LOOSE], &owed),
                )
            })
            .unwrap();
        assert_eq!(fits, (true, false));
    }

    #[test]
    fn matching_items_share_a_space_and_different_ones_do_not() {
        let (mut world, mailbox) = world_with_box();
        // One space short of full, the last taken by a single beaker.
        for _ in 0..MAILBOX_CAPACITY - 1 {
            world.spawn(Stored(mailbox));
        }
        world.spawn((
            Stored(mailbox),
            crate::containers::Container::new(crate::containers::ContainerKind::Beaker),
        ));
        let beaker = Some(StackKey::Empty(crate::containers::ContainerKind::Beaker));
        let large = Some(StackKey::Empty(
            crate::containers::ContainerKind::LargeBeaker,
        ));
        let (more_beakers, a_large_one, too_many) = world
            .run_system_once(move |mail: Mail| {
                (
                    mail.fits(&[beaker; 9], &[]),
                    mail.fits(&[large], &[]),
                    mail.fits(&[beaker; 10], &[]),
                )
            })
            .unwrap();
        assert!(more_beakers, "nine more beakers join the one already in");
        assert!(!a_large_one, "a different size needs its own space");
        assert!(!too_many, "a stack holds ten");
    }

    #[test]
    fn without_a_mailbox_nothing_fits() {
        let mut world = World::new();
        world.init_resource::<MailClaims>();
        assert_eq!(
            world
                .run_system_once(|mut mail: Mail| mail.reserve(&[LOOSE], &[]))
                .unwrap(),
            None
        );
    }

    #[test]
    fn the_chemist_side_is_the_working_face() {
        let mailbox = Transform::from_translation(Vec3::new(0.5, 1.0, 4.0))
            .with_rotation(Quat::from_rotation_y((-90.0f32).to_radians()));
        assert!(on_chemist_side(&mailbox, Vec3::new(-1.0, 0.0, 4.0)));
        assert!(!on_chemist_side(&mailbox, Vec3::new(2.0, 0.0, 4.0)));
    }
}
