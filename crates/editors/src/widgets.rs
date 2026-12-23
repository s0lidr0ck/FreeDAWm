//! The knob face and the wheel rules the editors share with the app's widgets.

use egui::{Color32, Mesh, Painter, Rect, Stroke, vec2};

/// Look of a [`knob`]: brushed dark metal (the default), light silver, or the large "hero" knob
/// with a segmented value ring for a module's main control.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum KnobStyle {
    #[default]
    Dark,
    Silver,
    Hero,
    /// The silver knob warmed to cream, with a dark pointer (Juke).
    Cream,
    /// [`KnobStyle::Hero`]'s segmented value ring around a cream cap (Juke's Tune and Pan).
    CreamHero,
}

impl KnobStyle {
    pub fn hero(self) -> bool {
        matches!(self, KnobStyle::Hero | KnobStyle::CreamHero)
    }

    /// A light cap with a dark pointer (silver or cream).
    pub fn light(self) -> bool {
        matches!(self, KnobStyle::Silver | KnobStyle::Cream | KnobStyle::CreamHero)
    }

    pub fn cream(self) -> bool {
        matches!(self, KnobStyle::Cream | KnobStyle::CreamHero)
    }
}

fn wheel_scrolls_id() -> egui::Id {
    egui::Id::new("soundcraft-wheel-scrolls")
}

/// Marks what is drawn next (until [`end_wheel_scrolls`]) as a scrolling area of knobs, the Mix
/// window's strips and drawers: there the wheel always scrolls and knobs, sliders and value
/// boxes ignore it (spec 2026-11-02 item 3). Plugin windows of their own keep the wheel.
pub fn begin_wheel_scrolls(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(wheel_scrolls_id(), true));
}

/// Ends [`begin_wheel_scrolls`].
pub fn end_wheel_scrolls(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<bool>(wheel_scrolls_id()));
}

/// Whether the wheel only scrolls here (see [`begin_wheel_scrolls`]): controls leave it alone.
pub fn wheel_scrolls(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(wheel_scrolls_id())).unwrap_or(false)
}

/// Points of smooth scroll that make one wheel notch (egui's native line scroll speed).
pub const KNOB_NOTCH_PX: f32 = 40.0;

/// The pointer angle for a normalised value, in radians: 0 = straight up, clockwise positive,
/// value 0 at -135° and 1 at +135°. Non-finite input reads as 0.
pub fn value_angle(v01: f32) -> f32 {
    let v = if v01.is_finite() { v01.clamp(0.0, 1.0) } else { 0.0 };
    (-135.0 + 270.0 * v).to_radians()
}

/// The 11 tick angles (every 27° over the sweep), in radians.
pub fn tick_angles() -> [f32; 11] {
    std::array::from_fn(|i| value_angle(i as f32 / 10.0))
}

/// The point at `radius` from `c` in the direction of `angle` (see [`value_angle`]).
pub fn polar(c: egui::Pos2, angle: f32, radius: f32) -> egui::Pos2 {
    c + vec2(angle.sin(), -angle.cos()) * radius
}

/// Every measurement of a knob of diameter `size`, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KnobGeom {
    /// Half the side of the allocated square.
    pub half: f32,
    /// Scale relative to the reference size of the style.
    pub s: f32,
    pub cap_r: f32,
    pub tick_r: f32,
    pub tick_w: f32,
    pub tick_len: f32,
    /// Pointer: start and end distance from the centre, and width.
    pub ptr_from: f32,
    pub ptr_to: f32,
    pub ptr_w: f32,
    /// Hero only: segmented ring radius and width.
    pub ring: Option<(f32, f32)>,
    pub glow_idle: f32,
    pub glow_hot: f32,
}

pub fn knob_geom(size: f32, style: KnobStyle) -> KnobGeom {
    let size = if size.is_finite() { size.clamp(8.0, 512.0) } else { 28.0 };
    let hero = style.hero();
    // The reference diameters the pixel values of the look were drawn at.
    let s = (size / if hero { 140.0 } else { 64.0 }).clamp(0.5, 2.0);
    let (tick_r, tick_w, tick_len) = if size < 24.0 { (size * 0.5 + 4.0, 1.0, 3.0) } else { (size * 0.5 + 9.0 * s, 2.0 * s, 6.0 * s) };
    let cap_r = if hero { size * (0.5 - 11.0 / 140.0) } else { size * 0.5 };
    let (top, len, w) = if hero { (0.10, 0.24, 4.0) } else { (0.11, 0.27, 3.0) };
    let d = 2.0 * cap_r;
    KnobGeom {
        half: (tick_r + tick_len * 0.5).max(size * 0.5) + 1.0,
        s,
        cap_r,
        tick_r,
        tick_w,
        tick_len,
        ptr_from: cap_r - top * d,
        ptr_to: cap_r - (top + len) * d,
        ptr_w: (w * s).max(1.5),
        ring: hero.then_some((size * 64.0 / 140.0, size * 10.0 / 140.0)),
        glow_idle: size * 0.5 + 8.0 * s,
        glow_hot: size * 0.5 + 28.0 * s,
    }
}

pub const DARK_CONIC: (f32, [(f32, [u8; 3]); 10]) = (
    20.0,
    [
        (0.00, [0x26, 0x28, 0x2e]),
        (0.10, [0x43, 0x46, 0x4f]),
        (0.22, [0x1b, 0x1c, 0x20]),
        (0.34, [0x2b, 0x2d, 0x33]),
        (0.46, [0x4a, 0x4d, 0x57]),
        (0.58, [0x1a, 0x1b, 0x1f]),
        (0.70, [0x30, 0x32, 0x3a]),
        (0.82, [0x49, 0x4c, 0x55]),
        (0.92, [0x20, 0x22, 0x27]),
        (1.00, [0x26, 0x28, 0x2e]),
    ],
);

pub const CREAM_CONIC: (f32, [(f32, [u8; 3]); 9]) = (
    0.0,
    [
        (0.00, [0xf4, 0xec, 0xdc]),
        (0.12, [0xcb, 0xbd, 0xa3]),
        (0.25, [0xfb, 0xf6, 0xec]),
        (0.37, [0xbd, 0xaf, 0x95]),
        (0.50, [0xf6, 0xee, 0xdf]),
        (0.62, [0xc8, 0xba, 0x9f]),
        (0.75, [0xfd, 0xf8, 0xef]),
        (0.87, [0xc0, 0xb2, 0x97]),
        (1.00, [0xf4, 0xec, 0xdc]),
    ],
);

pub const SILVER_CONIC: (f32, [(f32, [u8; 3]); 9]) = (
    0.0,
    [
        (0.00, [0xf1, 0xf1, 0xf1]),
        (0.12, [0xb9, 0xba, 0xbd]),
        (0.25, [0xfb, 0xfb, 0xfb]),
        (0.37, [0xa9, 0xaa, 0xad]),
        (0.50, [0xf4, 0xf4, 0xf4]),
        (0.62, [0xb7, 0xb8, 0xbb]),
        (0.75, [0xfc, 0xfc, 0xfc]),
        (0.87, [0xac, 0xad, 0xb1]),
        (1.00, [0xf1, 0xf1, 0xf1]),
    ],
);

/// The colour of a conic gradient at `t` (0..1 of the turn), interpolating between `stops`.
pub fn conic_color(stops: &[(f32, [u8; 3])], t: f32) -> Color32 {
    let t = if t.is_finite() { t.rem_euclid(1.0) } else { 0.0 };
    let mut prev = stops.first().copied().unwrap_or((0.0, [0, 0, 0]));
    for &(at, c) in stops {
        if t <= at {
            let span = at - prev.0;
            let k = if span > 0.0 { (t - prev.0) / span } else { 1.0 };
            let [a, b] = [prev.1, c].map(|[r, g, b]| Color32::from_rgb(r, g, b));
            return a.lerp_to_gamma(b, k);
        }
        prev = (at, c);
    }
    let [r, g, b] = prev.1;
    Color32::from_rgb(r, g, b)
}

/// `c` brightened by the fraction `k` (0.07 = 7 % brighter).
pub fn brighten(c: Color32, k: f32) -> Color32 {
    let f = 1.0 + k.clamp(0.0, 1.0);
    let ch = |v: u8| (f32::from(v) * f).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgba_premultiplied(ch(c.r()), ch(c.g()), ch(c.b()), c.a())
}

/// A disabled/bypassed knob's colour: desaturated to 30 % and at 42 % opacity.
pub fn knob_disabled(c: Color32) -> Color32 {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    let grey = 0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b);
    let mix = |v: u8| (grey + (f32::from(v) - grey) * 0.3).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgba_unmultiplied(mix(r), mix(g), mix(b), a).gamma_multiply(0.42)
}

/// Adds a ring band from radius `r0` to `r1` around `c`, coloured per angle at each edge.
pub fn ring_band(mesh: &mut Mesh, c: egui::Pos2, r0: f32, r1: f32, inner: impl Fn(f32) -> Color32, outer: impl Fn(f32) -> Color32) {
    const N: u32 = 72;
    let base = mesh.vertices.len() as u32;
    for i in 0..=N {
        let a = std::f32::consts::TAU * i as f32 / N as f32;
        mesh.colored_vertex(polar(c, a, r0), inner(a));
        mesh.colored_vertex(polar(c, a, r1), outer(a));
    }
    for i in 0..N {
        let k = base + 2 * i;
        mesh.add_triangle(k, k + 1, k + 2);
        mesh.add_triangle(k + 1, k + 2, k + 3);
    }
}

/// A thick arc from angle `a0` to `a1` (see [`value_angle`]).
pub fn arc(p: &Painter, c: egui::Pos2, r: f32, a0: f32, a1: f32, stroke: Stroke) {
    let n = (((a1 - a0).abs() * r / 3.0).ceil() as usize).clamp(2, 128);
    let pts: Vec<egui::Pos2> = (0..=n).map(|i| polar(c, a0 + (a1 - a0) * i as f32 / n as f32, r)).collect();
    p.add(egui::Shape::line(pts, stroke));
}

/// Paints a knob body centred on `c`. `hot` (0..1) is the hover/drag glow, `fx` maps every colour
/// (disabled look).
pub fn paint_knob(
    p: &Painter,
    c: egui::Pos2,
    g: &KnobGeom,
    style: KnobStyle,
    norm: f32,
    accent: Color32,
    hot: f32,
    dark_bg: bool,
    fx: &dyn Fn(Color32) -> Color32,
) {
    let hot = hot.clamp(0.0, 1.0);
    let angle = value_angle(norm);

    // Accent glow halo: a soft radial falloff from the cap edge.
    let glow_a = 0.10 + (0.65 - 0.10) * hot;
    let glow_r = g.glow_idle + (g.glow_hot - g.glow_idle) * hot;
    let mid = g.cap_r + (glow_r - g.cap_r) * 0.35;
    let mut glow = Mesh::default();
    ring_band(&mut glow, c, g.cap_r * 0.9, mid, |_| fx(accent.gamma_multiply(glow_a)), |_| fx(accent.gamma_multiply(glow_a * 0.3)));
    ring_band(&mut glow, c, mid, glow_r, |_| fx(accent.gamma_multiply(glow_a * 0.3)), |_| Color32::TRANSPARENT);
    p.add(glow);

    // Ticks.
    let tick = if dark_bg { Color32::from_rgba_unmultiplied(190, 194, 204, 115) } else { Color32::from_rgba_unmultiplied(70, 72, 80, 115) };
    for a in tick_angles() {
        p.line_segment([polar(c, a, g.tick_r - g.tick_len * 0.5), polar(c, a, g.tick_r + g.tick_len * 0.5)], Stroke::new(g.tick_w, fx(tick)));
    }

    // Hero: segmented value ring over a dark base, lit in the accent up to the value.
    if let Some((ring_r, ring_w)) = g.ring {
        let (a0, a1) = (value_angle(0.0), value_angle(1.0));
        arc(p, c, ring_r, a0, a1, Stroke::new(ring_w, fx(Color32::from_rgb(0x15, 0x16, 0x1a))));
        let period = std::f32::consts::TAU / 60.0;
        let dashes = ((a1 - a0) / period).round() as usize;
        let unlit = Color32::from_rgba_unmultiplied(0x9a, 0x9d, 0xa6, 178);
        for i in 0..dashes {
            let d0 = a0 + period * (i as f32 + 0.25);
            let d1 = d0 + period * 0.5;
            let lit = (d0 + d1) * 0.5 <= angle + 1e-4 && norm > 0.0;
            arc(p, c, ring_r, d0, d1, Stroke::new(ring_w * 0.6, fx(if lit { accent } else { unlit })));
        }
    }

    // Drop shadow below the cap.
    for (dy, grow, a) in [(2.0, 0.0, 0.30), (4.0, 1.0, 0.20), (7.0, 3.0, 0.12), (10.0, 5.0, 0.07)] {
        p.circle_filled(c + vec2(0.0, dy * g.s), g.cap_r + grow * g.s, fx(Color32::from_black_alpha((a * 255.0) as u8)));
    }

    // Cap: conic brushed metal.
    let silver = style.light();
    let (from_deg, stops): (f32, &[(f32, [u8; 3])]) = if style.cream() {
        (CREAM_CONIC.0, &CREAM_CONIC.1)
    } else if silver {
        (SILVER_CONIC.0, &SILVER_CONIC.1)
    } else {
        (DARK_CONIC.0, &DARK_CONIC.1)
    };
    let lift = 0.07 * hot;
    let mut cap = Mesh::default();
    const SEG: u32 = 72;
    for i in 0..SEG {
        let (t0, t1) = (i as f32 / SEG as f32, (i + 1) as f32 / SEG as f32);
        let ang = |t: f32| from_deg.to_radians() + std::f32::consts::TAU * t;
        let k = cap.vertices.len() as u32;
        cap.colored_vertex(c, fx(brighten(conic_color(stops, (t0 + t1) * 0.5), lift)));
        cap.colored_vertex(polar(c, ang(t0), g.cap_r), fx(brighten(conic_color(stops, t0), lift)));
        cap.colored_vertex(polar(c, ang(t1), g.cap_r), fx(brighten(conic_color(stops, t1), lift)));
        cap.add_triangle(k, k + 1, k + 2);
    }
    p.add(cap);

    // Fine machined rings.
    if g.cap_r * 2.0 >= 24.0 {
        let mut r = 2.4;
        let mut light = true;
        while r < g.cap_r - 1.0 {
            let col = if light { Color32::from_white_alpha(11) } else { Color32::from_black_alpha(26) };
            p.circle_stroke(c, r, Stroke::new(1.0, fx(col)));
            r += 2.4;
            light = !light;
        }
    }

    // Top highlight: radial glow at (50 %, 28 %) of the cap.
    let hl_c = c + vec2(0.0, -g.cap_r * if silver { 0.48 } else { 0.44 });
    let hl_a = if silver { 0.8 } else { 0.16 };
    let mut hl = Mesh::default();
    ring_band(&mut hl, hl_c, 0.0, g.cap_r * 0.55, |_| fx(Color32::from_white_alpha((hl_a * 255.0) as u8)), |_| Color32::TRANSPARENT);
    p.add(hl);

    // Rim: inner light edge, inner bottom shadow, thin outer ring.
    p.circle_stroke(c, g.cap_r - 0.75, Stroke::new(1.5, fx(Color32::from_white_alpha(41))));
    let band = (g.cap_r * 0.18).max(1.5);
    let shadow_a = if silver { 0.35 } else { 0.75 };
    let mut inner = Mesh::default();
    ring_band(
        &mut inner,
        c,
        g.cap_r - band,
        g.cap_r,
        |_| Color32::TRANSPARENT,
        |a| {
            // Strongest at the bottom (angle pi), none above the equator.
            let k = (-a.cos()).max(0.0);
            fx(Color32::from_black_alpha((shadow_a * k * k * 255.0) as u8))
        },
    );
    p.add(inner);
    if style.cream() {
        p.circle_stroke(c, g.cap_r + 0.5, Stroke::new(1.0, fx(Color32::from_rgba_unmultiplied(90, 78, 64, 153))));
    } else if silver {
        p.circle_stroke(c, g.cap_r + 0.5, Stroke::new(1.0, fx(Color32::from_rgba_unmultiplied(90, 90, 98, 153))));
    } else {
        p.circle_stroke(c, g.cap_r + 1.0, Stroke::new(2.0, fx(Color32::from_rgb(0x0e, 0x0f, 0x12))));
    }

    // Pointer: a rounded bar with a faint dark edge.
    let (a, b) = (polar(c, angle, g.ptr_from), polar(c, angle, g.ptr_to));
    let ptr = if style.cream() {
        Color32::from_rgb(0x2a, 0x22, 0x1b)
    } else if silver {
        Color32::from_rgb(0x24, 0x26, 0x2b)
    } else {
        Color32::from_rgb(0xf3, 0xf1, 0xec)
    };
    let edge = fx(Color32::from_black_alpha(if silver { 40 } else { 110 }));
    let w = g.ptr_w;
    p.line_segment([a, b], Stroke::new(w + 1.2, edge));
    p.circle_filled(a, (w + 1.2) * 0.5, edge);
    p.circle_filled(b, (w + 1.2) * 0.5, edge);
    p.line_segment([a, b], Stroke::new(w, fx(ptr)));
    p.circle_filled(a, w * 0.5, fx(ptr));
    p.circle_filled(b, w * 0.5, fx(ptr));
}

/// The DAW knob's face, filling the square `rect` (its ticks and glow included) for a normalised
/// `v01`, with no interaction: the editors draw it where the VST has a knob and handle the
/// gestures as the VST does. `hovered` or `active` light the glow as [`knob`] does.
pub fn paint_knob_face(p: &Painter, rect: Rect, v01: f32, accent: Color32, style: KnobStyle, hovered: bool, active: bool) {
    let side = rect.width().min(rect.height());
    if !side.is_finite() || side <= 2.0 {
        return;
    }
    // The diameter whose allocated square (`2 * half`) fits `side`: one correction of a guess.
    let mut size = side * 0.6;
    for _ in 0..3 {
        let g = knob_geom(size, style);
        size *= side / (2.0 * g.half).max(1.0);
    }
    let g = knob_geom(size, style);
    let v = if v01.is_finite() { v01.clamp(0.0, 1.0) } else { 0.0 };
    let hot = if hovered || active { 1.0 } else { 0.0 };
    paint_knob(p, rect.center(), &g, style, v, accent, hot, true, &|c| c);
}

pub fn quad(mesh: &mut Mesh, r: Rect, [tl, tr, bl, br]: [Color32; 4]) {
    let i = mesh.vertices.len() as u32;
    for (p, c) in [(r.left_top(), tl), (r.right_top(), tr), (r.left_bottom(), bl), (r.right_bottom(), br)] {
        mesh.colored_vertex(p, c);
    }
    mesh.add_triangle(i, i + 1, i + 2);
    mesh.add_triangle(i + 1, i + 2, i + 3);
}

/// Fills `r` with a vertical gradient from `top` to `bottom`.
pub fn vgradient(p: &Painter, r: Rect, top: Color32, bottom: Color32) {
    let mut mesh = Mesh::default();
    quad(&mut mesh, r, [top, top, bottom, bottom]);
    p.add(mesh);
}
