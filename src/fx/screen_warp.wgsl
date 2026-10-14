// What a bloodstream does to the picture itself. Every field at zero is an
// exact passthrough; see `screen_warp.rs` for which status drives which.
#import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput

struct ScreenWarp {
    time: f32,
    // Hallucination: the walls breathe.
    warp: f32,
    // Hallucination: colour fringes, strongest at the screen edge.
    chroma: f32,
    // Drunk / concussed: a drifting second image.
    ghost: f32,
    // Blurred / concussed.
    blur: f32,
}

@group(0) @binding(0) var screen_texture: texture_2d<f32>;
@group(0) @binding(1) var screen_sampler: sampler;
@group(0) @binding(2) var<uniform> fx: ScreenWarp;

// Every branch below is on a uniform, so sampling stays in uniform control flow.
fn tap(uv: vec2<f32>) -> vec3<f32> {
    if fx.blur <= 0.0 {
        return textureSample(screen_texture, screen_sampler, uv).rgb;
    }
    let step = fx.blur * 0.0035;
    var sum = vec3<f32>(0.0);
    for (var x = -1; x <= 1; x++) {
        for (var y = -1; y <= 1; y++) {
            sum += textureSample(screen_texture, screen_sampler, uv + vec2<f32>(f32(x), f32(y)) * step).rgb;
        }
    }
    return sum / 9.0;
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let t = fx.time;
    let centre = in.uv - vec2<f32>(0.5);
    // Zero at the crosshair, so aiming never moves; full by the edges.
    let edge = clamp(length(centre) * 2.0, 0.0, 1.0);

    var uv = in.uv;
    if fx.warp > 0.0 {
        let ripple = vec2<f32>(
            sin(in.uv.y * 8.0 + t * 1.3) + sin(in.uv.y * 3.0 - t * 0.7),
            cos(in.uv.x * 7.0 + t * 1.1) + cos(in.uv.x * 2.5 - t * 0.6),
        );
        uv += ripple * 0.006 * fx.warp * edge;
        // A slow inhale/exhale of the whole frame.
        uv += centre * sin(t * 0.8) * 0.025 * fx.warp * edge;
    }

    var color = tap(uv);
    if fx.chroma > 0.0 {
        let shift = centre * edge * 0.02 * fx.chroma;
        color = vec3<f32>(tap(uv + shift).r, color.g, tap(uv - shift).b);
    }
    if fx.ghost > 0.0 {
        let offset = vec2<f32>(sin(t * 0.7), cos(t * 0.53) * 0.4) * 0.018 * fx.ghost;
        color = mix(color, tap(uv + offset), 0.35 * min(fx.ghost, 1.0));
    }
    return vec4<f32>(color, 1.0);
}
