"""Render the UI's item portraits from game models and botanical specimens.

Run from any directory:
  blender --background --factory-startup --python tools/render_item_thumbnails.py
Optional Blender script arguments: -- --only bottle,produce_aloe
The checked-in PNGs need no Blender installation at runtime.
"""

import math
import re
import sys
from pathlib import Path

import bpy
from mathutils import Vector

ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / "assets/ui/items"
OUTPUT.mkdir(parents=True, exist_ok=True)
MODELS = ROOT / "assets/3dassets/glb"
KIT = ROOT / "assets/3dassets/station_starter_kit/glb"
ONLY = set()
if "--" in sys.argv:
    args = sys.argv[sys.argv.index("--") + 1:]
    if args and args[0] == "--only":
        ONLY = set(args[1].split(","))


def material(name, color, metallic=0.0):
    # Catalogue colors are sRGB (the same values Bevy passes to Color::srgb).
    # Blender's shader socket takes linear RGB; treating them as linear washes
    # the specimens and indicator-paper colors out to almost white.
    color = tuple(c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4 for c in color)
    mat = bpy.data.materials.new(name)
    mat.diffuse_color = (*color, 1)
    mat.use_nodes = True
    shader = mat.node_tree.nodes.get("Principled BSDF")
    shader.inputs["Base Color"].default_value = (*color, 1)
    shader.inputs["Roughness"].default_value = 0.38
    shader.inputs["Metallic"].default_value = metallic
    return mat


def ball(at, scale, mat, ico=False):
    if ico:
        bpy.ops.mesh.primitive_ico_sphere_add(subdivisions=1, radius=1, location=at)
    else:
        bpy.ops.mesh.primitive_uv_sphere_add(segments=20, ring_count=12, location=at)
    obj = bpy.context.object
    obj.scale = scale
    obj.data.materials.append(mat)
    return obj


def box(at, scale, mat, bevel=0.05):
    bpy.ops.mesh.primitive_cube_add(size=1, location=at)
    obj = bpy.context.object
    obj.scale = scale
    bpy.ops.object.transform_apply(location=False, rotation=False, scale=True)
    obj.data.materials.append(mat)
    mod = obj.modifiers.new("Soft edges", "BEVEL")
    mod.width = bevel
    mod.segments = 3
    obj.modifiers.new("Weighted normals", "WEIGHTED_NORMAL")
    return obj


def cylinder(at, radius, depth, mat):
    bpy.ops.mesh.primitive_cylinder_add(vertices=32, radius=radius, depth=depth, location=at)
    obj = bpy.context.object
    obj.data.materials.append(mat)
    return obj


def leaf(at, scale, mat, angle=0):
    obj = ball(at, scale, mat)
    obj.rotation_euler = (0, angle, angle * 0.45)
    return obj


def pointed_leaf(at, length, width, mat, angle=0, lean=0.6):
    """A tapered, folded leaf with a clear tip even in a 40px portrait."""
    vertices = [
        (0, 0, 0), (-width, 0, length * 0.36),
        (0, -width * 0.28, length * 0.45), (width, 0, length * 0.36),
        (0, 0, length),
    ]
    mesh = bpy.data.meshes.new("Folded leaf")
    mesh.from_pydata(vertices, [], [(0, 1, 2), (0, 2, 3), (1, 4, 2), (2, 4, 3)])
    mesh.materials.append(mat)
    obj = bpy.data.objects.new("Folded leaf", mesh)
    bpy.context.collection.objects.link(obj)
    obj.location = at
    obj.rotation_euler = (0, lean, angle)
    mod = obj.modifiers.new("Leaf thickness", "SOLIDIFY")
    mod.thickness = width * 0.12
    return obj


def stem_between(start, end, radius, mat):
    start, end = Vector(start), Vector(end)
    obj = cylinder((start + end) / 2, radius, (end - start).length, mat)
    obj.rotation_euler = (end - start).to_track_quat("Z", "Y").to_euler()
    return obj


def specimen(slug, color):
    green = material("Leaf", (0.18, 0.42, 0.20))
    bright = material("Specimen", color)
    pale = material("Stem", (0.81, 0.78, 0.61))
    if any(s in slug for s in ("mushroom", "amanita", "angel", "glowshroom")):
        for x, y, z, size in [(-0.24, 0, 0, 0.85), (0.27, 0.08, 0, 0.65)]:
            cylinder((x, y, z + size * 0.5), size * 0.13, size, pale)
            ball((x, y, z + size), (size * 0.52, size * 0.52, size * 0.23), bright)
            for angle in range(0, 360, 90):
                a = math.radians(angle)
                ball((x + math.cos(a) * size * 0.24, y + math.sin(a) * size * 0.24, z + size * 1.17), (0.045, 0.045, 0.025), pale)
    elif slug == "poppy":
        cylinder((0, 0, 0.5), 0.035, 1.0, green)
        for i in range(5):
            a = i * math.tau / 5
            ball((math.cos(a) * 0.25, math.sin(a) * 0.25, 1.0), (0.28, 0.26, 0.08), bright)
        ball((0, 0, 1.08), (0.12, 0.12, 0.07), material("Seeds", (0.13, 0.10, 0.09)))
        leaf((0.18, 0, 0.5), (0.1, 0.06, 0.34), green, 0.7)
    elif slug == "corn":
        ball((0, 0, 0.5), (0.24, 0.24, 0.65), bright)
        for z in range(7):
            for i in range(8):
                a = i * math.tau / 8
                ball((math.cos(a) * 0.22, math.sin(a) * 0.22, z * 0.15 + 0.06), (0.075, 0.075, 0.065), bright)
        for sign in (-1, 1):
            leaf((sign * 0.21, 0, 0.28), (0.14, 0.2, 0.5), green, sign * 0.6)
    elif "geode" in slug:
        ball((0, 0, 0.2), (0.6, 0.45, 0.4), material("Rock", (0.23, 0.25, 0.30)), True)
        for x, y, z in [(-0.23, -0.16, 0.48), (0.16, -0.15, 0.62), (0.3, 0.12, 0.39)]:
            obj = ball((x, y, z), (0.19, 0.19, 0.43), bright, True)
            obj.rotation_euler.y = x
    elif slug == "fermentation_culture":
        glass = material("Culture dish", (0.50, 0.70, 0.74), 0.3)
        agar = material("Agar", (0.79, 0.68, 0.37))
        cylinder((0, 0, 0.05), 0.66, 0.12, glass)
        cylinder((0, 0, 0.12), 0.59, 0.05, agar)
        for x, y, size in [(-0.2, -0.18, 0.14), (0.22, 0.14, 0.18), (-0.13, 0.26, 0.1), (0.24, -0.25, 0.09)]:
            ball((x, y, 0.17), (size, size, 0.035), bright)
        # The lid sits behind the seeded dish, like a prepared lab specimen.
        cylinder((0.1, 0.55, 0.01), 0.65, 0.05, glass)
    elif slug == "giant_spider_venom_sac":
        membrane = material("Organic membrane", (0.57, 0.62, 0.36))
        ball((0, 0, 0.35), (0.42, 0.36, 0.5), membrane)
        ball((0, -0.17, 0.31), (0.31, 0.26, 0.31), bright)
        cylinder((0, 0, 0.9), 0.09, 0.22, pale)
        for i in range(4):
            a = i * math.tau / 4
            stem_between((0, 0, 0.83), (math.cos(a) * 0.33, math.sin(a) * 0.28, 0.26), 0.018, pale)
    elif slug == "toxic_pufferfish":
        belly = material("Puffer belly", (0.89, 0.84, 0.62))
        ink = material("Puffer eyes", (0.07, 0.10, 0.11))
        ball((0, 0, 0.45), (0.48, 0.38, 0.48), bright)
        ball((0, -0.21, 0.3), (0.41, 0.23, 0.28), belly)
        for sign in (-1, 1):
            ball((sign * 0.28, -0.32, 0.61), (0.10, 0.07, 0.11), pale)
            ball((sign * 0.28, -0.38, 0.61), (0.055, 0.025, 0.06), ink)
            leaf((sign * 0.48, 0.02, 0.39), (0.18, 0.09, 0.08), pale, sign * 0.3)
        ball((0, -0.43, 0.37), (0.07, 0.028, 0.045), ink)
        leaf((0, 0.48, 0.44), (0.25, 0.11, 0.20), pale)
        for i in range(7):
            a = i * math.tau / 7
            start = (math.cos(a) * 0.38, math.sin(a) * 0.27, 0.67)
            end = (math.cos(a) * 0.54, math.sin(a) * 0.4, 0.9)
            stem_between(start, end, 0.02, pale)
    elif slug == "koibean":
        pod = material("Bean pod", (0.32, 0.52, 0.25))
        leaf((-0.12, 0.12, 0.13), (0.64, 0.22, 0.12), pod, 0.2)
        for x in (-0.38, -0.08, 0.22):
            ball((x, -0.1, 0.22), (0.2, 0.16, 0.17), bright)
        leaf((0.28, 0.35, 0.17), (0.46, 0.18, 0.14), pod, -0.3)
    elif "berries" in slug or "cherries" in slug:
        for i in range(7):
            a = i * 2.4
            ball((math.cos(a) * 0.3, math.sin(a) * 0.25, 0.15 + i * 0.055), (0.2, 0.17, 0.2), bright)
        leaf((0.05, 0, 0.7), (0.3, 0.1, 0.1), green, 0.3)
    elif "fruit" in slug:
        ball((0, 0, 0.4), (0.48, 0.4, 0.45), bright, "sac" in slug)
        cylinder((0, 0, 0.87), 0.035, 0.2, green)
        leaf((0.17, 0, 0.9), (0.23, 0.08, 0.08), green, 0.3)
    elif slug == "aloe":
        for i in range(9):
            a = i * math.tau / 9
            pointed_leaf((0, 0, 0.03), 1.1 if i % 2 else 0.88, 0.15, bright, a, 0.6 if i % 2 else 1.0)
    elif slug == "curare_vine":
        points = [(math.sin(i * 1.8) * 0.17, math.cos(i * 1.8) * 0.12, i * 0.17) for i in range(8)]
        for i, (a, b) in enumerate(zip(points, points[1:])):
            stem_between(a, b, 0.028, green)
            pointed_leaf(b, 0.42, 0.15, bright, i * 2.4, 1.2)
    elif slug == "tobacco":
        for i in range(3):
            pointed_leaf(((i - 1) * 0.10, 0, 0), 1.1, 0.25, bright, i * 2.1, 0.65)
    elif slug == "omega_weed":
        cylinder((0, 0, 0.3), 0.035, 0.6, green)
        for i in range(7):
            pointed_leaf((0, 0, 0.52), 0.65 if i % 2 else 0.5, 0.07, bright, i * math.tau / 7, 1.1)
    else:
        # Ambrosia has a tall herb silhouette, unlike Aloe's low rosette.
        cylinder((0, 0, 0.6), 0.035, 1.2, green)
        for i in range(6):
            pointed_leaf((0, 0, 0.2 + i * 0.13), 0.45, 0.12, bright, i * 2.4, 1.25)
        blossoms = material("Herb flowers", (0.93, 0.76, 0.26) if slug == "ambrosia_deus" else (0.71, 0.79, 0.62))
        for x, y, z in [(-0.09, 0, 1.22), (0.08, 0.03, 1.29), (0, -0.07, 1.18)]:
            ball((x, y, z), (0.09, 0.09, 0.11), blossoms)


def prop(slug):
    steel = material("Steel", (0.50, 0.63, 0.68), 0.4)
    teal = material("Teal", (0.24, 0.68, 0.67), 0.2)
    paper = material("Paper", (0.85, 0.82, 0.68))
    dark = material("Dark", (0.12, 0.18, 0.22))
    if slug == "pill":
        ball((0, 0, 0.2), (0.58, 0.24, 0.24), paper)
        ball((0.23, 0, 0.2), (0.35, 0.245, 0.245), teal)
    elif slug == "patch":
        box((0, 0, 0.05), (1.1, 0.8, 0.08), paper)
        box((0, 0, 0.1), (0.5, 0.4, 0.04), teal)
    elif slug.startswith("ph-paper"):
        colors = {"strong-acid": (0.9, 0.25, 0.24), "acid": (0.9, 0.58, 0.24), "neutral": (0.3, 0.75, 0.4), "base": (0.3, 0.6, 0.9), "strong-base": (0.6, 0.3, 0.8)}
        tint = next((v for k, v in colors.items() if slug == f"ph-paper-{k}"), (0.85, 0.82, 0.68))
        box((0, 0, 0.03), (0.32, 1.2, 0.04), paper)
        box((0, -0.39, 0.06), (0.32, 0.4, 0.02), material("Indicator", tint))
    elif slug == "stock-tank":
        cylinder((0, 0, 0.55), 0.42, 1.1, steel)
        cylinder((0, 0, 1.15), 0.19, 0.14, dark)
        box((0, -0.42, 0.58), (0.48, 0.04, 0.4), teal)
        box((0, -0.47, 0.58), (0.1, 0.04, 0.31), paper)
    elif slug == "overclock":
        box((0, 0, 0.2), (0.85, 0.6, 0.4), dark)
        for x in (-0.25, -0.08, 0.09, 0.26):
            bpy.ops.mesh.primitive_torus_add(major_radius=0.26, minor_radius=0.045, location=(x, 0, 0.3), rotation=(0, math.pi / 2, 0))
            bpy.context.object.data.materials.append(teal)
        box((0, -0.34, 0.16), (0.64, 0.1, 0.08), steel)
    elif slug == "smoke-projector":
        cylinder((0, 0, 0.4), 0.34, 0.8, steel)
        cylinder((0, 0, 0.87), 0.23, 0.16, dark)
        box((0, -0.34, 0.38), (0.5, 0.06, 0.28), teal)
    elif slug == "mop":
        cylinder((0, 0, 0.7), 0.035, 1.4, steel)
        for i in range(7):
            ball(((i - 3) * 0.09, 0, 0), (0.07, 0.16, 0.15), paper)
    elif slug == "document":
        box((0, 0, 0), (0.85, 1.1, 0.03), paper)
        for i in range(5):
            box((0, 0.3 - i * 0.14, 0.03), (0.6, 0.035, 0.01), teal)
    else:
        box((0, 0, 0.32), (0.9, 0.72, 0.64), paper)
        box((0, 0, 0.65), (0.93, 0.75, 0.07), dark)
        box((0, -0.37, 0.32), (0.2, 0.025, 0.65), teal)


def clear():
    bpy.ops.object.select_all(action="SELECT")
    bpy.ops.object.delete(use_global=False)


def render(slug, model=None, botanical=None):
    if ONLY and slug not in ONLY:
        return
    clear()
    if model:
        bpy.ops.import_scene.gltf(filepath=str(model))
        # Glass must remain legible when composited over the dark menu stage.
        for mat in bpy.data.materials:
            if mat.use_nodes:
                shader = mat.node_tree.nodes.get("Principled BSDF")
                if shader and shader.inputs["Alpha"].default_value < 1:
                    # More opaque than the world glass so the silhouette reads
                    # on dark menus, with enough samples to avoid alpha noise.
                    shader.inputs["Alpha"].default_value = 0.38
                    shader.inputs["Transmission Weight"].default_value = 0
                    shader.inputs["Roughness"].default_value = 0.28
    elif botanical:
        specimen(slug.removeprefix("produce_"), botanical)
    else:
        prop(slug)
    objects = [o for o in bpy.context.scene.objects if o.type == "MESH"]
    bpy.context.view_layer.update()
    corners = [o.matrix_world @ Vector(c) for o in objects for c in o.bound_box]
    low = Vector(tuple(min(p[i] for p in corners) for i in range(3)))
    high = Vector(tuple(max(p[i] for p in corners) for i in range(3)))
    center = (low + high) / 2
    span = max((high - low).length, 0.001)
    # Normalize roots, keeping imported hierarchies intact.
    for obj in list(bpy.context.scene.objects):
        if obj.parent is None:
            obj.location = (obj.location - center) * (2 / span)
            obj.scale *= 2 / span
    bpy.context.view_layer.update()
    corners = [o.matrix_world @ Vector(c) for o in objects for c in o.bound_box]
    camera_data = bpy.data.cameras.new("Portrait")
    camera = bpy.data.objects.new("Portrait", camera_data)
    bpy.context.collection.objects.link(camera)
    camera.location = (3, -5, 3)
    camera.rotation_euler = (-camera.location).to_track_quat("-Z", "Y").to_euler()
    camera_data.type = "ORTHO"
    inverse = camera.rotation_euler.to_matrix().transposed()
    projected = [inverse @ p for p in corners]
    width = max(p.x for p in projected) - min(p.x for p in projected)
    height = max(p.y for p in projected) - min(p.y for p in projected)
    camera_data.ortho_scale = max(width, height * 4 / 3) * 1.22
    bpy.context.scene.camera = camera
    for pos, energy, size in [((-3, -4, 6), 650, 4), ((4, -1, 3), 450, 3), ((0, 4, 4), 850, 3)]:
        data = bpy.data.lights.new("Softbox", "AREA")
        data.energy, data.size = energy, size
        light = bpy.data.objects.new("Softbox", data)
        bpy.context.collection.objects.link(light)
        light.location = pos
        light.rotation_euler = (-light.location).to_track_quat("-Z", "Y").to_euler()
    scene = bpy.context.scene
    scene.world.color = (0.24, 0.24, 0.24)
    scene.render.engine = "CYCLES"
    scene.cycles.samples = 128 if model else 32
    scene.cycles.use_denoising = True
    scene.render.resolution_x, scene.render.resolution_y = 192, 144
    scene.render.resolution_percentage = 100
    scene.render.film_transparent = True
    scene.render.image_settings.file_format = "PNG"
    scene.render.image_settings.color_mode = "RGBA"
    scene.view_settings.view_transform = "AgX"
    scene.render.filepath = str(OUTPUT / f"{slug}.png")
    bpy.ops.render.render(write_still=True)
    print(f"THUMBNAIL {slug}", flush=True)


for slug, filename in {
    "beaker": "chem_beaker", "large-beaker": "chem_large_beaker",
    "bottle": "chem_bottle", "bulk-container": "chem_bulk_container",
    "syringe": "chem_syringe", "charge": "chem_charge",
    "spray-bottle": "chem_spray_bottle", "syringe-gun": "chem_syringe_gun",
    "pressure-sprayer": "chem_pressure_sprayer", "water-gun": "chem_water_gun",
    "chemical-jet": "chem_chemical_jet", "wrench": "tool_wrench",
    "baton": "tool_baton", "staff": "tool_staff", "axe": "tool_axe",
}.items():
    render(slug, MODELS / f"{filename}.glb")
for slug, filename in {
    "heat-plate": "bench_heat_plate", "dosing-pump": "bench_dosing_pump",
    "cooling-coil": "bench_cooling_module", "dual-feed": "bench_dual_feed",
}.items():
    render(slug, KIT / f"{filename}.glb")
for slug in ("pill", "patch", "smoke-projector", "stock-tank", "overclock", "parcel", "document", "mop", "ph-paper", "ph-paper-strong-acid", "ph-paper-acid", "ph-paper-neutral", "ph-paper-base", "ph-paper-strong-base"):
    render(slug)
source = (ROOT / "assets/data/station.produce.ron").read_text(encoding="utf-8")
for match in re.finditer(r'id:\s*"([^"]+)"\s*,\s*name:\s*"[^"]+"\s*,\s*color:\s*\(([^)]+)\)', source):
    render("produce_" + match[1], botanical=tuple(float(v.strip()) for v in match[2].split(",") if v.strip()))
