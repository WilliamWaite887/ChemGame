//! Approved Fulpstation imports. Keep these paths identical to the public
//! release requirements and the provenance records in tools/fulp_audio_sources.json.
use super::Sfx;

pub(super) const FAN_LOOP: &str = "sounds/sound_machines_fan_fan_loop.ogg";
pub(super) const HEATER_LOOP: &str = "sounds/sound_machines_oven_oven_loop_mid.ogg";
pub(super) const MAINTENANCE_AMBIENCE: [&str; 2] = [
    "sounds/sound_ambience_maintenance_ambimaint6.ogg",
    "sounds/sound_ambience_maintenance_ambimaint8.ogg",
];
pub(super) const DISTANT_RUMBLE: &str =
    "sounds/sound_ambience_earth_rumble_earth_rumble_distant1.ogg";

pub(super) const ONE_SHOTS: &[(Sfx, &str)] = &[
    (
        Sfx::FootstepFloor,
        "sounds/sound_effects_footstep_floor1.ogg",
    ),
    (
        Sfx::FootstepMetal,
        "sounds/sound_effects_footstep_plating1.ogg",
    ),
    (
        Sfx::ElectricalArc,
        "sounds/sound_effects_sparks_sparks1.ogg",
    ),
    (Sfx::TissueCrack, "sounds/sound_effects_wounds_crack1.ogg"),
    (
        Sfx::PatchApply,
        "sounds/sound_items_gauze_bandage_begin1.ogg",
    ),
    (
        Sfx::BackpackStore,
        "sounds/sound_items_handling_backpack_backpack_drop1.ogg",
    ),
    (
        Sfx::BackpackTake,
        "sounds/sound_items_handling_backpack_backpack_pickup1.ogg",
    ),
    (
        Sfx::BeakerPlace,
        "sounds/sound_items_handling_beaker_place.ogg",
    ),
    (
        Sfx::LiquidSlosh,
        "sounds/sound_items_handling_reagent_containers_default_default_liquid_slosh1.ogg",
    ),
    (Sfx::AssaultImpact, "sounds/sound_items_weapons_genhit1.ogg"),
    (
        Sfx::AiPowerDown,
        "sounds/sound_items_weapons_gun_tesla_power_breaker_fan.ogg",
    ),
    (Sfx::TissueHit, "sounds/sound_items_weapons_slice.ogg"),
    (
        Sfx::LeverStart,
        "sounds/sound_machines_lever_lever_start.ogg",
    ),
    (Sfx::LeverStop, "sounds/sound_machines_lever_lever_stop.ogg"),
    (
        Sfx::HeaterStart,
        "sounds/sound_machines_oven_oven_loop_start.ogg",
    ),
    (
        Sfx::HeaterStop,
        "sounds/sound_machines_oven_oven_loop_end.ogg",
    ),
    (Sfx::Speak, "sounds/sound_misc_bloop.ogg"),
    (
        Sfx::RadioUrgent,
        "sounds/sound_misc_highlight_sounds_Beep.ogg",
    ),
    (Sfx::UiClose, "sounds/sound_misc_ui_toggleoffcombat.ogg"),
    (Sfx::UiOpen, "sounds/sound_misc_ui_togglecombat.ogg"),
    (Sfx::UiClick, "sounds/sound_misc_menu_ui_select1.ogg"),
    (Sfx::AiHardwareStrain, "sounds/sound_misc_metal_creak.ogg"),
    (
        Sfx::ChangelingReveal,
        "sounds/sound_mobs_humanoids_human_hiss_human_hiss.ogg",
    ),
    (
        Sfx::SpeakChitter,
        "sounds/sound_mobs_humanoids_moth_moth_chitter.ogg",
    ),
    (
        Sfx::TissueBurst,
        "sounds/sound_mobs_non-humanoids_alien_alien_explode.ogg",
    ),
    (
        Sfx::SpeakWarble,
        "sounds/sound_mobs_non-humanoids_roro_roro_warble.ogg",
    ),
    (
        Sfx::VentBlast,
        "sounds/sound_effects_compressed_air_air_shoot.ogg",
    ),
    (
        Sfx::SyringeDraw,
        "sounds/sound_effects_compressed_air_air_suck.ogg",
    ),
    (Sfx::TerminalError, "sounds/terminal_error.ogg"),
    (Sfx::TerminalOff, "sounds/terminal_off.ogg"),
    (Sfx::TerminalOn, "sounds/terminal_on.ogg"),
    (Sfx::TerminalProcessing, "sounds/terminal_processing.ogg"),
    (Sfx::TerminalPrompt, "sounds/terminal_prompt.ogg"),
    (Sfx::TerminalConfirm, "sounds/terminal_prompt_confirm.ogg"),
    (Sfx::TerminalDeny, "sounds/terminal_prompt_deny.ogg"),
    (Sfx::TerminalSuccess, "sounds/terminal_success.ogg"),
    // ponytail: Changeling placeholders, reusing files already credited above
    // until real thumps, knocks and bangs are sourced. Swapping one is a path.
    (Sfx::WallThump, "sounds/sound_items_weapons_genhit1.ogg"),
    (
        Sfx::VictimKnock,
        "sounds/sound_effects_footstep_plating1.ogg",
    ),
    (
        Sfx::VictimKnockFaint,
        "sounds/sound_effects_footstep_plating1.ogg",
    ),
    (
        Sfx::ChangelingSettle,
        "sounds/sound_effects_wounds_crack1.ogg",
    ),
    (Sfx::HatchBang, "sounds/sound_items_weapons_genhit1.ogg"),
];

#[cfg(test)]
pub(super) fn paths() -> impl Iterator<Item = &'static str> {
    ONE_SHOTS
        .iter()
        .map(|(_, path)| *path)
        .chain([FAN_LOOP, HEATER_LOOP, DISTANT_RUMBLE])
        .chain(MAINTENANCE_AMBIENCE)
}
