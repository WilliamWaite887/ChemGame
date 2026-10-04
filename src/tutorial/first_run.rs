//! One automatic introduction, independent of course completion or skipping.
use super::*;
use crate::net::LaunchMode;

#[derive(Debug, Serialize, Deserialize)]
struct Record {
    version: u32,
    started: bool,
}

/// Default is inactive so small test apps never auto-launch or write a profile.
#[derive(Resource, Default)]
pub(crate) struct FirstRun {
    pending: bool,
    path: Option<std::path::PathBuf>,
}

impl FirstRun {
    pub(crate) fn pending(&self) -> bool {
        self.pending
    }

    #[cfg(test)]
    pub(crate) fn pending_for_test() -> Self {
        Self {
            pending: true,
            path: None,
        }
    }

    fn mark_started(&mut self) {
        self.pending = false;
        self.save();
    }

    fn load_at(path: std::path::PathBuf, returning: bool) -> Self {
        let record = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| ron::from_str::<Record>(&text).ok())
            .filter(|record| record.version == 1);
        let pending = record.map_or(!returning, |record| !record.started);
        let first = Self {
            pending,
            path: Some(path),
        };
        // Record eligibility before the agreement is accepted. Quitting on
        // that screen must not turn a fresh player into a returning one.
        first.save();
        first
    }

    fn save(&self) {
        let Some(path) = self.path.as_ref() else {
            return;
        };
        let record = Record {
            version: 1,
            started: !self.pending,
        };
        let Ok(text) = ron::ser::to_string_pretty(&record, default()) else {
            return;
        };
        if let Some(parent) = path.parent() {
            if let Err(error) = std::fs::create_dir_all(parent) {
                warn!("could not record the tutorial introduction: {error}");
                return;
            }
        }
        if let Err(error) = std::fs::write(path, text) {
            warn!("could not record the tutorial introduction: {error}");
        }
    }
}

/// Kept across exercise restarts, removed when the player actually leaves.
#[derive(Resource)]
pub(crate) struct FirstRunSession;

/// An accepted invite waits while the newcomer learns the solo lab.
#[derive(Resource, Clone, Copy)]
pub(crate) struct DeferredJoin(pub LaunchMode);

/// Restored by the menu only after the solo transport has been torn down.
#[derive(Resource, Clone, Copy)]
pub(crate) struct JoinAfterTraining(pub LaunchMode);

pub(super) fn load(world: &mut World) {
    if !cfg!(feature = "trenchbroom") || crate::legal::bypassed() {
        world.insert_resource(FirstRun::default());
        return;
    }
    let returning = world
        .get_resource::<crate::legal::Acceptance>()
        .is_some_and(|accepted| accepted.0)
        || world.resource::<Profile>().0.version == 1
        || !crate::saves::list_slots().is_empty();
    world.insert_resource(FirstRun::load_at(
        crate::saves::data_root().join("onboarding.ron"),
        returning,
    ));
}

pub(super) fn start(world: &mut World) {
    let mode = *world.resource::<LaunchMode>();
    if matches!(mode, LaunchMode::Join(_) | LaunchMode::JoinSteam(_)) {
        world.insert_resource(DeferredJoin(mode));
    }
    world.insert_resource(FirstRunSession);
    launch(world, "bearings".into());
    world.resource_mut::<FirstRun>().mark_started();
}

pub(crate) fn leave(world: &mut World) {
    world.remove_resource::<FirstRunSession>();
    if let Some(join) = world.remove_resource::<DeferredJoin>() {
        if world.resource::<State<AppState>>().get() == &AppState::MainMenu {
            world.insert_resource(join.0);
            world
                .resource_mut::<NextState<AppState>>()
                .set(AppState::Connecting);
            return;
        }
        world.insert_resource(JoinAfterTraining(join.0));
    }
    world
        .resource_mut::<NextState<AppState>>()
        .set(AppState::MainMenu);
}

pub(super) fn entered_career(world: &mut World) {
    if world.get_resource::<SessionKind>() != Some(&SessionKind::Training) {
        world.remove_resource::<FirstRunSession>();
        world.remove_resource::<DeferredJoin>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn introduction_is_saved_once_and_is_independent_of_completion() {
        let root = std::env::temp_dir().join(format!(
            "chemgame-onboarding-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let path = root.join("onboarding.ron");
        let mut first = FirstRun::load_at(path.clone(), false);
        assert!(first.pending());
        // Even after accepting the agreement, an interrupted startup resumes
        // the introduction rather than taking the returning-player shortcut.
        assert!(FirstRun::load_at(path.clone(), true).pending());
        first.mark_started();
        assert!(!FirstRun::load_at(path, false).pending());
        assert!(TrainingProgress::default().completed.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn returning_players_are_not_forced_into_training_after_an_update() {
        let root = std::env::temp_dir().join(format!(
            "chemgame-onboarding-returning-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let path = root.join("onboarding.ron");
        assert!(!FirstRun::load_at(path.clone(), true).pending());
        assert!(!FirstRun::load_at(path, false).pending());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn leaving_with_an_invite_waits_for_the_solo_session_to_close() {
        let mut world = World::new();
        let join = LaunchMode::Join("127.0.0.1:5327".parse().unwrap());
        world.insert_resource(State::new(AppState::Playing));
        world.insert_resource(NextState::<AppState>::default());
        world.insert_resource(LaunchMode::Singleplayer);
        world.insert_resource(FirstRunSession);
        world.insert_resource(DeferredJoin(join));
        leave(&mut world);
        assert!(!world.contains_resource::<FirstRunSession>());
        assert!(!world.contains_resource::<DeferredJoin>());
        assert_eq!(*world.resource::<LaunchMode>(), LaunchMode::Singleplayer);
        assert_eq!(world.resource::<JoinAfterTraining>().0, join);
        assert!(matches!(
            world.resource::<NextState<AppState>>(),
            NextState::Pending(AppState::MainMenu)
        ));
    }

    #[test]
    fn an_invite_retained_at_the_menu_can_be_joined_directly() {
        let mut world = World::new();
        let join = LaunchMode::Join("127.0.0.1:5327".parse().unwrap());
        world.insert_resource(State::new(AppState::MainMenu));
        world.insert_resource(NextState::<AppState>::default());
        world.insert_resource(DeferredJoin(join));
        leave(&mut world);
        assert_eq!(*world.resource::<LaunchMode>(), join);
        assert!(!world.contains_resource::<JoinAfterTraining>());
        assert!(matches!(
            world.resource::<NextState<AppState>>(),
            NextState::Pending(AppState::Connecting)
        ));
    }
}
