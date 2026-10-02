"""Author ChemGame's bundled action manifest/configs in Valve KeyValues format.

Structure follows the installed Steamworks SDK example. Live import/remapping is
an acceptance gate; generation and name checks do not establish device behavior.
"""
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1] / "release"
OUT = ROOT / "steam-input"
TYPES = ("neptune", "xboxone", "xbox360", "ps4", "ps5", "switch_pro", "generic")
GAME = "interact back inspect wheel book pause sprint proximity_voice handset_voice pack_slot_1 pack_slot_2 pack_slot_3 pack_slot_4 crew label drop drink apply use_hand switch_hand combine_hands menu_wheel pack_wheel".split()
PANELS = "confirm back book pause inspect crew proximity_voice handset_voice up down left right previous_tab next_tab text_entry menu_wheel pack_wheel".split()

def block(key, children, indent=0):
    pad = "    " * indent
    lines = [pad + json.dumps(key), pad + "{"]
    for name, value in children:
        if isinstance(value, list): lines.append(block(name, value, indent + 1))
        else: lines.append(pad + "    " + json.dumps(name) + " " + json.dumps(str(value)))
    return "\n".join(lines + [pad + "}"])

def actions():
    return [(name, [("title", "#" + name), ("legacy_set", "0"),
                   ("StickPadGyro", [("move", [("title", "#move"), ("input_mode", "joystick_move")]),
                     (("look" if name == "Gameplay" else "panel_look"), [("title", "#look"), ("input_mode", "absolute_mouse" if name == "Gameplay" else "joystick_move")])]),
                   ("Button", [(a, "#" + a) for a in buttons])]) for name, buttons in [("Gameplay", GAME), ("Panels", PANELS)]]

def localization():
    names = sorted(set(GAME + PANELS + ["Gameplay", "Panels", "move", "look"]))
    return [("english", [("title", "ChemGame controls"), ("description", "Chemistry, voice and panel navigation")]
             + [(name, name.replace("_", " ").capitalize()) for name in names])]

def binding(action_set, action):
    return [("activators", [("Full_Press", [("bindings", [("binding", f"game_action {action_set} {action}")])])])]

def controller(kind):
    result = [("version", "3"), ("revision", "1"), ("title", "#title"), ("description", "#description"),
              ("controller_type", "controller_" + kind), ("actions", actions()), ("localization", localization())]
    groups, presets = [], []
    for index, action_set in enumerate(("Gameplay", "Panels")):
        roaming = action_set == "Gameplay"
        mappings = []
        def group(source, mode, inputs=None, analog=None):
            ident = str(len(groups))
            values = [("id", ident), ("mode", mode), ("inputs", [(key, binding(action_set, action)) for key, action in (inputs or [])])]
            if analog:
                values.append(("settings", [("virtual_mode", "1")]))
                values.append(("gameactions", [(action_set, analog)]))
            groups.append(("group", values))
            mappings.append((ident, source + " active"))
        group("button_diamond", "four_buttons", [("button_a", "interact" if roaming else "confirm"), ("button_b", "back")]
              + ([("button_x", "inspect"), ("button_y", "wheel")] if roaming else [("button_x", "text_entry")]))
        group("switch", "switches", [("button_escape", "pause"), ("button_menu", "book")]
              + ([] if roaming else [("left_bumper", "previous_tab"), ("right_bumper", "next_tab")]))
        group("left_trigger", "trigger", [("edge", "proximity_voice")])
        group("right_trigger", "trigger", [("edge", "handset_voice")])
        group("joystick", "joystick_move", [("click", "sprint")] if roaming else [], "move")
        # pack_wheel is a hold wheel: the open wheel switches Steam to the
        # Panels set, so the click must be bound in both or the hold drops.
        # menu_wheel is declared but unbound until sprint's new home is chosen.
        group("right_joystick", "joystick_mouse" if roaming else "joystick_move", [("click", "pack_wheel")],
              "look" if roaming else "panel_look")
        group("dpad", "dpad", list(zip(("dpad_north", "dpad_east", "dpad_south", "dpad_west"),
                                       ("pack_slot_1", "pack_slot_2", "pack_slot_3", "pack_slot_4") if roaming else ("up", "right", "down", "left"))))
        # Mouse-only verbs need a pad home. Use-hand remains available through
        # the action wheel's Apply entry; switching and combining need direct
        # bindings because they have no wheel fallback.
        if roaming:
            group("switch", "switches", [("left_bumper", "switch_hand"),
                                         ("right_bumper", "combine_hands")])
        presets.append(("preset", [("id", str(index)), ("name", action_set), ("group_source_bindings", mappings)]))
    return block("controller_mappings", result + groups + presets + [("settings", [])]) + "\n"

def main():
    OUT.mkdir(exist_ok=True)
    for kind in TYPES: (OUT / (kind + ".vdf")).write_text(controller(kind), encoding="utf-8")
    config = [("controller_" + kind, [("0", [("path", kind + ".vdf")])]) for kind in TYPES]
    (OUT / "actions.vdf").write_text(block("Action Manifest", [("configurations", config), ("actions", actions()), ("localization", localization())]) + "\n", encoding="utf-8")
    (ROOT / "steam-input-files.json").write_text(json.dumps(["steam-input/actions.vdf"] + [f"steam-input/{kind}.vdf" for kind in TYPES], indent=2) + "\n", encoding="utf-8")

if __name__ == "__main__": main()
