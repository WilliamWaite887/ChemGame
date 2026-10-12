// Raymarched smoke for one deck (src/air/volume.rs).
//
// The box is drawn by its back faces, so this runs whether the camera is
// inside or outside it. Each ray is cut short by the depth prepass, so walls
// and furniture hide the smoke behind them. The deck's 2D field gives colour
// (rgb) and thickness (a); thickness also sets how far below the ceiling the
// smoke layer reaches, so thin smoke hangs overhead and thick smoke fills the
// room to the floor.

#import bevy_pbr::{
    forward_io::VertexOutput,
    mesh_view_bindings::{view, globals},
    prepass_utils,
    view_transformations::{frag_coord_to_ndc, position_ndc_to_world},
}

struct SmokeParams {
    // World x, z of the field's corner; its size in metres.
    field: vec4<f32>,
    // Floor, ceiling, units/m² that render fully thick.
    deck: vec4<f32>,
    box_min: vec4<f32>,
    box_max: vec4<f32>,
}

@group(#{MATERIAL_BIND_GROUP}) @binding(0) var<uniform> params: SmokeParams;
@group(#{MATERIAL_BIND_GROUP}) @binding(1) var field_texture: texture_2d<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(2) var field_sampler: sampler;
@group(#{MATERIAL_BIND_GROUP}) @binding(3) var noise_texture: texture_3d<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(4) var noise_sampler: sampler;

const MAX_STEPS: i32 = 32;
const STEP_METRES: f32 = 0.25;
// Light lost per metre through smoke at full thickness.
const EXTINCTION: f32 = 1.6;

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let eye = view.world_position;
    let ray = normalize(in.world_position.xyz - eye);

    // Where the ray is inside the box.
    let inverse = 1.0 / ray;
    let t_low = (params.box_min.xyz - eye) * inverse;
    let t_high = (params.box_max.xyz - eye) * inverse;
    let t_enter = max(max(min(t_low.x, t_high.x), min(t_low.y, t_high.y)), min(t_low.z, t_high.z));
    var t_exit = min(min(max(t_low.x, t_high.x), max(t_low.y, t_high.y)), max(t_low.z, t_high.z));

    // Stop at whatever solid thing the camera sees here. Reverse-Z: a depth
    // of 0 is nothing at all. A camera without a depth prepass sees smoke
    // through walls rather than failing to compile.
#ifdef DEPTH_PREPASS
    let depth = prepass_utils::prepass_depth(in.position, 0u);
    if depth > 0.0 {
        let solid = position_ndc_to_world(vec3(frag_coord_to_ndc(in.position).xy, depth));
        t_exit = min(t_exit, distance(solid, eye));
    }
#endif
    let t_start = max(t_enter, 0.0);
    if t_exit <= t_start {
        discard;
    }

    let span = t_exit - t_start;
    let steps = clamp(i32(ceil(span / STEP_METRES)), 1, MAX_STEPS);
    let step_length = span / f32(steps);
    // Jitter the start per pixel so the steps do not band.
    let jitter = fract(52.9829189 * fract(dot(in.position.xy, vec2(0.06711056, 0.00583715))));

    let floor_y = params.deck.x;
    let ceiling_y = params.deck.y;
    let time = globals.time;
    var colour = vec3(0.0);
    var through = 1.0;
    for (var i = 0; i < steps; i += 1) {
        let p = eye + ray * (t_start + (f32(i) + jitter) * step_length);
        let uv = (p.xz - params.field.xy) / params.field.zw;
        let cell = textureSampleLevel(field_texture, field_sampler, uv, 0.0);
        if cell.a <= 0.002 {
            continue;
        }
        // Thick smoke reaches further down from the ceiling.
        let bottom = mix(ceiling_y - 1.0, floor_y, sqrt(cell.a));
        let layer = smoothstep(bottom - 0.35, bottom + 0.35, p.y)
            * (1.0 - smoothstep(ceiling_y - 0.1, ceiling_y, p.y));
        let drift = vec3(time * 0.035, time * 0.05, -time * 0.025);
        let wisp = textureSampleLevel(noise_texture, noise_sampler, p * 0.3 + drift, 0.0).r;
        let density = cell.a * layer * (0.45 + 1.1 * wisp);
        let absorbed = 1.0 - exp(-density * EXTINCTION * step_length);
        // Unlit, but a little darker toward the floor so it reads as a volume.
        let shade = mix(0.55, 0.85, clamp((p.y - floor_y) / (ceiling_y - floor_y), 0.0, 1.0));
        colour += through * absorbed * cell.rgb * shade;
        through *= 1.0 - absorbed;
        if through < 0.02 {
            break;
        }
    }
    return vec4(colour, 1.0 - through);
}
