// Windows Vista Aero & macOS Liquid Glass procedural backdrops and rounded card-edge rims.
// Pure ALU (no loops, no texture fetches), dual-style and dual-mode in one pipeline.

struct Params {
    // xy = viewport size (pt), zw = viewport min (pt)
    view: vec4f,
    // xy = normalized pointer (0..1, or <0 when off), z = is_srgb (0/1), w = motion_on (0/1)
    state: vec4f,
    // Card cutout in points: xy = center, zw = half_size (z <= 0 => full backdrop mode)
    card: vec4f,
    // x = corner radius (pt), y = style (0.0 = Vista Aero, 1.0 = macOS Liquid Glass), z = grayscale amount [0, 1], w = unused
    metrics: vec4f,
    // Backdrop palette (gamma-encoded RGB)
    base: vec4f,
    teal: vec4f,
    cyan: vec4f,
    emerald: vec4f,
}

@group(0) @binding(0) var<uniform> u: Params;

struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> Vertex {
    let uv = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return Vertex(vec4f(uv * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 0.0, 1.0), uv);
}

// Interleaved gradient noise (Jimenez 2014), matching `egui.wgsl` without trig precision artifacts.
fn dither_noise(frag_px: vec2f) -> f32 {
    let f = 0.06711056 * frag_px.x + 0.00583715 * frag_px.y;
    return (fract(52.9829189 * fract(f)) - 0.5) * (0.95 / 255.0);
}

fn vista_aurora_color(uv: vec2f, frag_px: vec2f) -> vec3f {
    // Deep sapphire ocean glass base, cooler at top-left and deeper toward bottom-right.
    let grad = clamp(uv.y * 0.72 + uv.x * 0.28, 0.0, 1.0);
    var col = mix(u.base.rgb * 1.24, u.base.rgb * 0.78, grad);

    // Ribbon 1: Vista Aero cerulean-teal curtain sweeping across the top chrome & tab bar.
    let w1 = uv.y - (0.13 + 0.10 * sin(uv.x * 3.15 + 0.35) + 0.05 * uv.x);
    let r1 = exp2(-w1 * w1 * 20.0) * (0.48 + 0.52 * smoothstep(0.0, 0.88, uv.x));
    col += u.teal.rgb * (0.44 * r1);

    // Ribbon 2: Vista Aurora emerald-aqua arc glowing softly behind the left sidebar & lower edge.
    let w2 = uv.y - (0.66 - 0.18 * sin(uv.x * 2.55 - 0.45) - 0.09 * uv.x);
    let r2 = exp2(-w2 * w2 * 13.0) * (0.42 + 0.58 * (1.0 - uv.x * 0.58));
    col += u.emerald.rgb * (0.28 * r2);

    // Ribbon 3: Glacial upper-chrome horizon glow behind tabs and sidebar header.
    let horizon = exp2(-uv.y * 6.2) * (0.24 + 0.22 * (1.0 - abs(uv.x - 0.32)));
    col += u.cyan.rgb * (0.19 * horizon);

    // Signature Windows Vista Aero 45-degree diagonal glass reflection streaks.
    let d = uv.x * 0.76 + uv.y * 0.64;
    let s1 = smoothstep(0.24, 0.345, d) * (1.0 - smoothstep(0.355, 0.52, d));
    let s2 = smoothstep(0.68, 0.725, d) * (1.0 - smoothstep(0.735, 0.83, d));
    let s3 = smoothstep(0.07, 0.115, d) * (1.0 - smoothstep(0.125, 0.21, d));
    let streak_fade = 0.62 + 0.38 * (1.0 - uv.y);
    let streak = (0.066 * s1 + 0.051 * s2 + 0.045 * s3) * streak_fade;
    col += mix(u.cyan.rgb, vec3f(0.92, 0.98, 1.0), 0.58) * streak;

    // Subtle pointer caustic (only when motion is enabled, never requests extra frames).
    if u.state.w > 0.5 && u.state.x >= 0.0 && u.state.y >= 0.0 {
        let delta = (uv - u.state.xy) * vec2f(u.view.x / max(u.view.y, 1.0), 1.0);
        let glint = exp2(-dot(delta, delta) * 16.0);
        col += mix(u.cyan.rgb, vec3f(0.90, 0.98, 1.0), 0.45) * (0.057 * glint);
    }

    // Fine 1-LSB dither prevents 8-bit banding on deep midnight sapphire gradients.
    return clamp(col + vec3f(dither_noise(frag_px)), vec3f(0.0), vec3f(1.0));
}

fn liquid_glass_color(uv: vec2f, frag_px: vec2f) -> vec3f {
    // Luminous airy macOS Tahoe crystal-mist base, lighter toward top-left and cool silver-blue below.
    let grad = clamp(uv.y * 0.58 + uv.x * 0.42, 0.0, 1.0);
    var col = mix(u.base.rgb * 1.06, u.base.rgb * 0.91, grad);

    // Broad radial optical bokeh blooms: no ribbons, no diagonal streaks.
    let p1 = (uv - vec2f(0.16, 0.14)) * vec2f(1.25, 1.55);
    let b1 = exp2(-dot(p1, p1) * 4.2);
    col = mix(col, u.cyan.rgb, 0.52 * b1);

    let p2 = (uv - vec2f(0.84, 0.28)) * vec2f(1.20, 1.40);
    let b2 = exp2(-dot(p2, p2) * 3.8);
    col = mix(col, u.teal.rgb, 0.42 * b2);

    let p3 = (uv - vec2f(0.22, 0.84)) * vec2f(1.15, 1.45);
    let b3 = exp2(-dot(p3, p3) * 4.0);
    col = mix(col, u.emerald.rgb, 0.38 * b3);

    let p4 = (uv - vec2f(0.78, 0.88)) * vec2f(1.30, 1.50);
    let b4 = exp2(-dot(p4, p4) * 4.6);
    col = mix(col, u.cyan.rgb, 0.28 * b4);

    // Soft sunlit optical horizon lift behind the top tab rail.
    let top_lift = exp2(-uv.y * 5.2) * (0.14 + 0.08 * (1.0 - abs(uv.x - 0.5)));
    col = mix(col, vec3f(1.0, 1.0, 1.0), top_lift);

    // Gentle optical lens pointer shimmer (gated on motion_on, never requests extra frames).
    if u.state.w > 0.5 && u.state.x >= 0.0 && u.state.y >= 0.0 {
        let delta = (uv - u.state.xy) * vec2f(u.view.x / max(u.view.y, 1.0), 1.0);
        let glint = exp2(-dot(delta, delta) * 14.0);
        col = mix(col, vec3f(1.0, 1.0, 1.0), 0.14 * glint);
    }

    return clamp(col + vec3f(dither_noise(frag_px)), vec3f(0.0), vec3f(1.0));
}

fn backdrop_color(uv: vec2f, frag_px: vec2f) -> vec3f {
    if u.metrics.y >= 0.5 {
        return liquid_glass_color(uv, frag_px);
    }
    return vista_aurora_color(uv, frag_px);
}

// The darkest and lightest tones of Zen mode, matching `egui.wgsl` and `eink.rs`.
const ZEN_INK = vec3f(20.0, 20.0, 19.0) / 255.0;
const ZEN_PAPER = vec3f(247.0, 245.0, 239.0) / 255.0;
const ZEN_WARMTH = vec3f(2.0, 0.0, -6.0) / 255.0;

// Exact IEC 61966-2-1 sRGB EOTF matching `egui.wgsl` (`linear_from_gamma_rgb`).
fn linear_from_gamma_rgb(srgb: vec3f) -> vec3f {
    let c = max(srgb, vec3f(0.0));
    let cutoff = c < vec3f(0.04045);
    let lower = c / vec3f(12.92);
    let higher = pow((c + vec3f(0.055)) / vec3f(1.055), vec3f(2.4));
    return select(higher, lower, cutoff);
}

// Smoothly maps gamma-encoded color into the warm Zen ink-to-paper ramp matching `egui.wgsl`.
fn zen_desaturate(rgb: vec3f) -> vec3f {
    let amount = clamp(u.metrics.z, 0.0, 1.0);
    if amount <= 0.0 {
        return rgb;
    }
    let weights = vec3f(0.299, 0.587, 0.114);
    let light = dot(rgb - ZEN_INK, weights) / dot(ZEN_PAPER - ZEN_INK, weights);
    let warm = 4.0 * max(light, 0.0) * max(1.0 - light, 0.0);
    let shade = ZEN_INK + (ZEN_PAPER - ZEN_INK) * light + ZEN_WARMTH * warm;
    return clamp(mix(rgb, shade, amount), vec3f(0.0), vec3f(1.0));
}

fn to_target(rgb: vec3f) -> vec3f {
    let c = zen_desaturate(rgb);
    if u.state.z > 0.5 {
        return linear_from_gamma_rgb(c);
    }
    return c;
}

// Returns `(rel.x, rel.y, signed_distance)` for the rounded card cutout in points.
fn card_rim_rel_sd(uv: vec2f) -> vec3f {
    let pt = u.view.zw + uv * u.view.xy;
    let rel = pt - u.card.xy;
    let r = clamp(u.metrics.x, 0.0, min(u.card.z, u.card.w));
    let q = abs(rel) - (u.card.zw - vec2f(r));
    let sd = length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r;
    return vec3f(rel, sd);
}

fn shade_card_rim(rel: vec2f, sd: f32, bg_gamma: vec3f) -> vec4f {
    // Anti-aliased exterior mask covering the 4 rounded corners pixel-identically to Mode 0.
    let out_a = smoothstep(-0.55, 0.55, sd);
    let bg = to_target(bg_gamma);

    let ny = clamp(rel.y / max(u.card.w, 1.0), -1.0, 1.0);
    let top_light = smoothstep(0.25, -0.98, ny);
    let bottom_light = smoothstep(-0.25, 0.98, ny);

    if u.metrics.y >= 0.5 {
        // macOS Liquid Glass: crisp white inner specular rim + subtle iridescent edge dispersion
        // + delicate outer cool-slate separation hairline against the luminous backdrop.
        let nx = clamp(rel.x / max(u.card.z, 1.0), -1.0, 1.0);
        let prism = mix(
            mix(u.teal.rgb, vec3f(1.0, 1.0, 1.0), 0.45),
            mix(u.emerald.rgb, vec3f(1.0, 1.0, 1.0), 0.45),
            nx * 0.5 + 0.5,
        );
        let inner_mask = smoothstep(-2.1, -0.75, sd) * (1.0 - smoothstep(-0.35, 0.25, sd));
        // Finishes cleanly inside the +1.0 pt clip expansion so straight edges never hard-clip.
        let outer_mask = smoothstep(-0.25, 0.25, sd) * (1.0 - smoothstep(0.40, 0.95, sd));
        let inner_gamma = mix(prism, vec3f(1.0, 1.0, 1.0), 0.42 + 0.54 * top_light);
        let inner_a = inner_mask * (0.46 + 0.44 * top_light + 0.10 * bottom_light);
        let outer_a = outer_mask * (0.14 + 0.08 * bottom_light);
        let inner_rgb = to_target(inner_gamma);
        let outer_rgb = to_target(vec3f(0.12, 0.21, 0.36));

        // Composite: inner specular rim OVER outer hairline OVER exterior Tahoe backdrop.
        let base_rgb = outer_rgb * outer_a + bg * out_a * (1.0 - outer_a);
        let base_a = outer_a + out_a * (1.0 - outer_a);
        let final_rgb = inner_rgb * inner_a + base_rgb * (1.0 - inner_a);
        let final_a = inner_a + base_a * (1.0 - inner_a);
        return vec4f(final_rgb, final_a);
    }

    // Windows Vista Aero: bright ice-white top catch-light + aqua caustic bottom Fresnel rim.
    let rim_mask = smoothstep(-1.75, -0.55, sd) * (1.0 - smoothstep(-0.1, 0.65, sd));
    let rim_gamma = mix(
        mix(vec3f(0.76, 0.92, 1.0), vec3f(0.42, 0.86, 1.0), bottom_light * 0.7),
        vec3f(0.93, 0.98, 1.0),
        top_light,
    );
    let rim_a = rim_mask * (0.20 + 0.44 * top_light + 0.14 * bottom_light);
    let rim_rgb = to_target(rim_gamma);

    let final_rgb = rim_rgb * rim_a + bg * out_a * (1.0 - rim_a);
    let final_a = rim_a + out_a * (1.0 - rim_a);
    return vec4f(final_rgb, final_a);
}

@fragment
fn fragment(v: Vertex) -> @location(0) vec4f {
    // Mode 0: full-window glass backdrop.
    if u.card.z <= 0.0 || u.card.w <= 0.0 {
        let col = to_target(backdrop_color(v.uv, v.position.xy));
        return vec4f(col, 1.0);
    }

    // Mode 1: seamless rounded-card corner cutout + style-specific refractive glass border.
    let geom = card_rim_rel_sd(v.uv);
    // Early discard everywhere inside the card interior before evaluating the backdrop.
    if geom.z < -2.4 {
        discard;
    }

    return shade_card_rim(geom.xy, geom.z, backdrop_color(v.uv, v.position.xy));
}

@group(1) @binding(0) var r_backdrop: texture_2d<f32>;

fn cached_backdrop_color(v: Vertex) -> vec3f {
    let max_coord = max(vec2<i32>(textureDimensions(r_backdrop, 0)) - vec2<i32>(1), vec2<i32>(0));
    let coord = clamp(vec2<i32>(v.position.xy), vec2<i32>(0), max_coord);
    var col = textureLoad(r_backdrop, coord, 0).rgb;
    if u.state.w > 0.5 && u.state.x >= 0.0 && u.state.y >= 0.0 {
        let delta = (v.uv - u.state.xy) * vec2f(u.view.x / max(u.view.y, 1.0), 1.0);
        let d2 = dot(delta, delta);
        if d2 < 0.75 {
            if u.metrics.y >= 0.5 {
                let glint = exp2(-d2 * 14.0);
                col = mix(col, vec3f(1.0, 1.0, 1.0), 0.14 * glint);
            } else {
                let glint = exp2(-d2 * 16.0);
                col += mix(u.cyan.rgb, vec3f(0.90, 0.98, 1.0), 0.45) * (0.057 * glint);
            }
        }
    }
    return clamp(col, vec3f(0.0), vec3f(1.0));
}

/// Fast cached Mode 0 backdrop: loads the pre-baked static backdrop texel in 1 op and only
/// evaluates the local pointer caustic inside its visible radius (`d2 < 0.75`).
@fragment
fn fragment_cached(v: Vertex) -> @location(0) vec4f {
    return vec4f(to_target(cached_backdrop_color(v)), 1.0);
}

/// Fast cached Mode 1 rounded-card corner cutout + refractive glass rim backed by `r_backdrop`.
@fragment
fn fragment_rim_cached(v: Vertex) -> @location(0) vec4f {
    if u.card.z <= 0.0 || u.card.w <= 0.0 {
        return vec4f(to_target(cached_backdrop_color(v)), 1.0);
    }
    let geom = card_rim_rel_sd(v.uv);
    if geom.z < -2.4 {
        discard;
    }

    return shade_card_rim(geom.xy, geom.z, cached_backdrop_color(v));
}
