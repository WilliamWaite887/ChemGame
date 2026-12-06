//! Shared object portraits: the same item in a catalogue, parcel and shelf.
use super::*;

/// Item identity beyond the liquid-container component.
pub(crate) type ItemPortraits<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static crate::produce::Produce>,
        Option<&'static crate::combat::MeleeWeapon>,
        Has<crate::machines::Overclock>,
        Has<crate::analysis_reports::AnalysisReport>,
    ),
>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ItemArt {
    Container(ContainerKind),
    Produce(crate::produce::ProduceId),
    Melee(crate::combat::MeleeKind),
    Bench(crate::bench::BenchModuleKind),
    Overclock,
    Parcel,
    Document,
}

impl ItemArt {
    /// The portrait for one item: its glassware kind, else whatever
    /// [`ItemPortraits`] says it is, else a parcel.
    pub(crate) fn of(
        container: Option<&Container>,
        (produce, weapon, overclock, report): (
            Option<&crate::produce::Produce>,
            Option<&crate::combat::MeleeWeapon>,
            bool,
            bool,
        ),
    ) -> Self {
        if let Some(container) = container {
            Self::Container(container.kind)
        } else if let Some(produce) = produce {
            Self::Produce(produce.0)
        } else if let Some(weapon) = weapon {
            Self::Melee(weapon.0)
        } else if overclock {
            Self::Overclock
        } else if report {
            Self::Document
        } else {
            Self::Parcel
        }
    }

    pub(super) fn slug(self) -> Option<&'static str> {
        use crate::{bench::BenchModuleKind as B, combat::MeleeKind as M};
        Some(match self {
            Self::Container(kind) => match kind {
                ContainerKind::Beaker => "beaker",
                ContainerKind::LargeBeaker => "large-beaker",
                ContainerKind::Bottle => "bottle",
                ContainerKind::BulkContainer => "bulk-container",
                ContainerKind::StockTank => "stock-tank",
                ContainerKind::Pill => "pill",
                ContainerKind::Syringe => "syringe",
                ContainerKind::ChemicalCharge5
                | ContainerKind::ChemicalCharge10
                | ContainerKind::ChemicalCharge20 => "charge",
                ContainerKind::SprayBottle => "spray-bottle",
                ContainerKind::Patch => "patch",
                ContainerKind::PhPaper => "ph-paper",
                ContainerKind::PhPaperStrongAcid => "ph-paper-strong-acid",
                ContainerKind::PhPaperAcid => "ph-paper-acid",
                ContainerKind::PhPaperNeutral => "ph-paper-neutral",
                ContainerKind::PhPaperBase => "ph-paper-base",
                ContainerKind::PhPaperStrongBase => "ph-paper-strong-base",
                ContainerKind::SmokeProjector => "smoke-projector",
                ContainerKind::SyringeGun => "syringe-gun",
                ContainerKind::PressureSprayer => "pressure-sprayer",
                ContainerKind::WaterGun => "water-gun",
                ContainerKind::Mop => "mop",
                ContainerKind::ChemicalJet => "chemical-jet",
            },
            Self::Melee(M::Wrench) => "wrench",
            Self::Melee(M::Baton) => "baton",
            Self::Melee(M::Staff) => "staff",
            Self::Melee(M::Axe) => "axe",
            Self::Bench(B::HeatPlate) => "heat-plate",
            Self::Bench(B::DosingPump) => "dosing-pump",
            Self::Bench(B::CoolingCoil) => "cooling-coil",
            Self::Bench(B::DualFeed) => "dual-feed",
            Self::Overclock => "overclock",
            Self::Parcel => "parcel",
            Self::Document => "document",
            Self::Produce(_) => return None,
        })
    }
}

pub(super) struct ItemArtAssets {
    fixed: std::collections::HashMap<&'static str, Handle<Image>>,
    produce: Vec<Handle<Image>>,
}

impl ItemArtAssets {
    pub(super) fn load(server: &AssetServer) -> Self {
        let mut arts: Vec<_> = ContainerKind::ALL
            .into_iter()
            .map(ItemArt::Container)
            .collect();
        arts.extend(
            [
                crate::combat::MeleeKind::Wrench,
                crate::combat::MeleeKind::Baton,
                crate::combat::MeleeKind::Staff,
                crate::combat::MeleeKind::Axe,
            ]
            .map(ItemArt::Melee),
        );
        arts.extend(crate::bench::BenchModuleKind::ALL.map(ItemArt::Bench));
        arts.extend([ItemArt::Overclock, ItemArt::Parcel, ItemArt::Document]);
        let fixed = arts
            .into_iter()
            .filter_map(|art| art.slug())
            .map(|slug| (slug, server.load(format!("ui/items/{slug}.png"))))
            .collect();
        // The same ordered catalogue that interns ProduceId in ProduceCatalog.
        let config: crate::produce::ProduceConfig =
            ron::from_str(include_str!("../../assets/data/station.produce.ron"))
                .expect("valid produce catalogue");
        let produce = config
            .kinds
            .iter()
            .map(|kind| server.load(format!("ui/items/produce_{}.png", kind.id)))
            .collect();
        Self { fixed, produce }
    }

    pub(super) fn image(&self, art: ItemArt) -> Handle<Image> {
        match art {
            ItemArt::Produce(id) => self
                .produce
                .get(id.index())
                .cloned()
                .unwrap_or_else(|| self.fixed["parcel"].clone()),
            _ => self.fixed[art.slug().expect("non-produce portrait has a slug")].clone(),
        }
    }
}

pub(super) fn portrait(
    icons: &BookIconAssets,
    art: ItemArt,
    width: f32,
    height: f32,
) -> impl Bundle {
    (
        ImageNode {
            image: icons.items.image(art),
            ..default()
        },
        Node {
            width: px(width),
            height: px(height),
            flex_shrink: 0.0,
            ..default()
        },
        Pickable::IGNORE,
    )
}

/// The shelf keeps chemistry facts beside the portrait; color is a second cue.
pub(crate) fn stored_portrait(
    parent: &mut ChildSpawnerCommands,
    icons: &BookIconAssets,
    art: ItemArt,
    liquid: Option<Liquid>,
    width: f32,
    height: f32,
) {
    parent
        .spawn((
            Node {
                width: px(width),
                height: px(height),
                flex_shrink: 0.0,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border_radius: BorderRadius::all(px(5)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.025, 0.04, 0.055, 0.65)),
            Pickable::IGNORE,
        ))
        .with_children(|stage| {
            stage.spawn(portrait(icons, art, width, height));
            if let Some(liquid) = liquid {
                stage
                    .spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(5),
                            right: px(5),
                            bottom: px(3),
                            height: px(3),
                            border_radius: BorderRadius::all(px(2)),
                            ..default()
                        },
                        BackgroundColor(TEXT_DIM.with_alpha(0.3)),
                        Pickable::IGNORE,
                    ))
                    .with_children(|track| {
                        track.spawn((
                            Node {
                                width: percent(liquid.percent),
                                height: percent(100),
                                border_radius: BorderRadius::all(px(2)),
                                ..default()
                            },
                            BackgroundColor(liquid.color()),
                            Pickable::IGNORE,
                        ));
                    });
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_portrait_has_a_checked_in_image() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            ImagePlugin::default(),
        ));
        app.init_resource::<BookIconAssets>();
        let icons = app.world().resource::<BookIconAssets>();
        for handle in icons.items.fixed.values().chain(&icons.items.produce) {
            let path = handle.path().unwrap().path();
            assert!(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("assets")
                    .join(path)
                    .is_file(),
                "missing portrait {}",
                path.display()
            );
        }
    }
}
