//! The knob face and the wheel rules the editors share with the app's widgets.

use crate::theme::{Tokens, bold, regular};
use egui::{Align2, Color32, CornerRadius, Mesh, Painter, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};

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

/// What a [`knob`] did this frame.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct KnobResponse {
    /// The new value, when the user changed it.
    pub changed: Option<f32>,
    /// Double-click: the caller should reset to the default (`changed` carries it too).
    pub reset: bool,
    /// The pointer is dragging the knob.
    pub dragging: bool,
}

/// Pixels of vertical drag that sweep a knob's whole range.
const KNOB_DRAG_PX: f32 = 200.0;

/// The value after dragging `dy_px` (screen y; negative = up = more) from `value`. 200 px is the
/// full range in normalised space, so log tapers feel even; `fine` is 10x slower. Always legal.
pub fn knob_drag(info: &soundcraft_dsp::ParamInfo, value: f32, dy_px: f32, fine: bool) -> f32 {
    let dy = if dy_px.is_finite() { dy_px } else { 0.0 };
    let k = if fine { 0.1 } else { 1.0 };
    let t = info.to_normalized(value) - dy / KNOB_DRAG_PX * k;
    info.from_normalized(t)
}

/// The value after `notches` of scroll wheel (positive = up = more): 1/100 of the range each.
pub fn knob_scroll(info: &soundcraft_dsp::ParamInfo, value: f32, notches: f32) -> f32 {
    let n = if notches.is_finite() { notches } else { 0.0 };
    info.from_normalized(info.to_normalized(value) + n * 0.01)
}

/// The next value of a toggle or choice parameter when clicked (wraps around).
pub fn knob_cycle(info: &soundcraft_dsp::ParamInfo, value: f32) -> f32 {
    let v = info.clamp(value);
    let next = if v + 1.0 > info.max { info.min } else { v + 1.0 };
    info.clamp(next)
}

/// A parameter knob: vertical drag (Shift = fine), scroll wheel (not in the Mix window's
/// strips, [`wheel_scrolls`]), double-click to reset, tooltip
/// with the formatted value while hovered or dragged. Toggle and choice parameters draw a small
/// pill that cycles on click. `accent` is the module/engine colour for the glow and hero ring; a
/// disabled `ui` draws the knob dimmed and desaturated.
pub fn knob(ui: &mut Ui, info: &soundcraft_dsp::ParamInfo, value: f32, size: f32, accent: Color32, style: KnobStyle) -> KnobResponse {
    knob_inner(ui, info, value, size, accent, style, false)
}

fn knob_inner(
    ui: &mut Ui,
    info: &soundcraft_dsp::ParamInfo,
    value: f32,
    size: f32,
    accent: Color32,
    style: KnobStyle,
    force_hot: bool,
) -> KnobResponse {
    use soundcraft_dsp::Unit;
    let t = Tokens::current();
    let value = info.clamp(value);
    let size = if size.is_finite() { size.clamp(8.0, 512.0) } else { 28.0 };
    let mut out = KnobResponse::default();
    let enabled = ui.is_enabled();
    let fx = move |c: Color32| if enabled { c } else { knob_disabled(c) };
    if matches!(info.unit, Unit::Toggle | Unit::Choice) {
        let h = (size * 0.5).max(14.0);
        let (r, resp) = ui.allocate_exact_size(vec2(size.max(28.0), h), Sense::click());
        let on = matches!(info.unit, Unit::Choice) || value >= 0.5;
        let fill = if on && matches!(info.unit, Unit::Toggle) { accent } else { t.button };
        let p = ui.painter();
        p.rect_filled(r, CornerRadius::same((h * 0.5) as u8), fx(fill));
        p.rect_stroke(r, CornerRadius::same((h * 0.5) as u8), Stroke::new(1.0, fx(t.button_border)), StrokeKind::Inside);
        let label = if matches!(info.unit, Unit::Choice) { info.format(value) } else { info.name.to_string() };
        let color = if on && matches!(info.unit, Unit::Toggle) { t.mode_on_text } else { t.text };
        p.with_clip_rect(r.shrink(2.0)).text(r.center(), Align2::CENTER_CENTER, label, regular(10.0), fx(color));
        if resp.clicked() {
            out.changed = Some(knob_cycle(info, value));
        }
        resp.on_hover_text(format!("{}: {}", info.name, info.format(value)));
        return out;
    }

    let g = knob_geom(size, style);
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(g.half * 2.0), Sense::click_and_drag());
    let start_key = resp.id.with("knob-start");
    let ctx = ui.ctx().clone();
    if resp.drag_started() {
        ctx.data_mut(|d| d.insert_temp(start_key, value));
    }
    if resp.dragged() {
        let start = ctx.data(|d| d.get_temp::<f32>(start_key)).unwrap_or(value);
        let dy = resp.total_drag_delta().map_or(0.0, |d| d.y);
        let fine = ui.input(|i| i.modifiers.shift);
        let v = knob_drag(info, start, dy, fine);
        if (v - value).abs() > f32::EPSILON {
            out.changed = Some(v);
        }
        out.dragging = true;
    }
    if resp.hovered() && enabled && !wheel_scrolls(ui.ctx()) {
        let notches = ui.input(|i| i.smooth_scroll_delta.y) / KNOB_NOTCH_PX;
        if notches != 0.0 {
            // The knob takes the wheel; the surrounding scroll area must not move too.
            ui.input_mut(|i| i.smooth_scroll_delta.y = 0.0);
            let v = knob_scroll(info, value, notches);
            if (v - value).abs() > f32::EPSILON {
                out.changed = Some(v);
            }
        }
    }
    if resp.double_clicked() {
        out.changed = Some(info.default);
        out.reset = true;
    }
    // Ctrl+click (Cmd+click): type the value.
    if enabled && crate::value_entry::wants_entry(ui, &resp) {
        crate::value_entry::open(ui, resp.id, &info.format(value));
    }
    if let Some(v) = crate::value_entry::show(ui, resp.id, r).and_then(|text| crate::value_entry::parse(info, &text))
        && (v - value).abs() > f32::EPSILON
    {
        out.changed = Some(v);
    }

    let shown = out.changed.unwrap_or(value);
    let hot_now = force_hot || (enabled && (resp.hovered() || out.dragging));
    let hot = if force_hot { 1.0 } else { ctx.animate_bool_with_time(resp.id.with("knob-glow"), hot_now, 0.12) };
    paint_knob(ui.painter(), r.center(), &g, style, info.to_normalized(shown), accent, hot, ui.visuals().dark_mode, &fx);
    let tip = format!("{}: {}", info.name, info.format(shown));
    if out.dragging {
        resp.show_tooltip_text(tip);
    } else {
        resp.on_hover_text(tip);
    }
    out
}

/// A [`knob`] with its name above (semi-bold; not for [`KnobStyle::Hero`]) and its value below.
pub fn knob_with_text(ui: &mut Ui, info: &soundcraft_dsp::ParamInfo, value: f32, size: f32, accent: Color32, style: KnobStyle) -> KnobResponse {
    let t = Tokens::current();
    let hero = style.hero();
    let size = if size.is_finite() { size.clamp(8.0, 512.0) } else { 28.0 };
    let label_px = (size * 0.2).clamp(9.0, 15.0);
    let value_px = if hero { (size * 0.14).clamp(11.0, 20.0) } else { (size * 0.2).clamp(9.0, 17.0) };
    let label_h = if hero { 0.0 } else { label_px + 4.0 };
    let side = knob_geom(size, style).half * 2.0;
    let w = side.max(size + 24.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, label_h + side + value_px + 4.0), Sense::hover());
    let knob_rect = Rect::from_center_size(egui::pos2(rect.center().x, rect.top() + label_h + side * 0.5), Vec2::splat(side));
    let out = ui.scope_builder(egui::UiBuilder::new().max_rect(knob_rect), |ui| knob(ui, info, value, size, accent, style)).inner;
    let fx = |c: Color32| if ui.is_enabled() { c } else { knob_disabled(c) };
    let p = ui.painter();
    if !hero {
        p.text(egui::pos2(rect.center().x, rect.top()), Align2::CENTER_TOP, info.name, bold(label_px), fx(t.text));
    }
    let shown = out.changed.unwrap_or(value);
    p.text(egui::pos2(rect.center().x, rect.bottom()), Align2::CENTER_BOTTOM, info.format(shown), regular(value_px), fx(t.text_dim));
    out
}

/// Adds `r` to `mesh` with a colour at each corner (top-left, top-right, bottom-left, bottom-right).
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

/// A rounded rectangle shaded from `top` to `bottom`, with egui's anti-aliased edges.
pub fn rounded_vgradient(p: &Painter, r: Rect, radius: f32, top: Color32, bottom: Color32) {
    let options = p.ctx().tessellation_options(|o| *o);
    let mut tessellator = egui::epaint::Tessellator::new(p.pixels_per_point(), options, [1, 1], Vec::new());
    let mut mesh = Mesh::default();
    tessellator.tessellate_rect(&egui::epaint::RectShape::filled(r, radius, Color32::WHITE), &mut mesh);
    for v in &mut mesh.vertices {
        let k = ((v.pos.y - r.min.y) / r.height()).clamp(0.0, 1.0);
        v.color = top.lerp_to_gamma(bottom, k).gamma_multiply(v.color.a() as f32 / 255.0);
    }
    p.add(mesh);
}

/// A sunken well in `fill`: a border, a shadow inside its top and a lit edge below.
pub fn inset(p: &Painter, r: Rect, fill: Color32) {
    let t = Tokens::current();
    p.rect(r, 2.0, fill, Stroke::new(1.0, t.border), StrokeKind::Inside);
    p.hline(r.min.x + 1.0..=r.max.x - 1.0, r.min.y + 1.5, Stroke::new(1.0, Color32::from_black_alpha(60)));
    p.hline(r.min.x + 2.0..=r.max.x - 2.0, r.max.y + 0.5, Stroke::new(1.0, t.edge_light));
}

/// What the track and master meters show (Preferences › Metering › Scale; this computer's
/// choice, `UiState::meter_scale`). The bar always spans the same dBFS range; an RMS scale
/// averages the level over 300 ms instead of following the peak, and a scale with a reference
/// level (VU, K-system) numbers its marks from that reference and turns yellow there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MeterScale {
    /// Sample peak, numbered in dBFS.
    #[default]
    Peak,
    /// RMS (300 ms), numbered in dBFS.
    Rms,
    /// Peak bar with the RMS level drawn inside it.
    PeakRms,
    /// RMS with VU ballistics, 0 VU at −18 dBFS.
    Vu,
    /// K-system: RMS, 0 at −20, −14 or −12 dBFS.
    K20,
    K14,
    K12,
    /// A peak programme meter as EBU Tech 3205 times its fall: 24 dB in 2.8 s, whatever the
    /// release preference; numbered from its alignment level, −18 dBFS. Its rise follows the
    /// sample peak (no 10 ms integration).
    Ppm,
}

impl MeterScale {
    /// Every scale: (id, label).
    pub const ALL: [(MeterScale, &'static str, &'static str); 8] = [
        (MeterScale::Peak, "peak", "Peak (dBFS)"),
        (MeterScale::Rms, "rms", "RMS (dBFS)"),
        (MeterScale::PeakRms, "peak_rms", "Peak + RMS"),
        (MeterScale::Vu, "vu", "VU (0 VU = −18 dBFS)"),
        (MeterScale::K20, "k20", "K-20"),
        (MeterScale::K14, "k14", "K-14"),
        (MeterScale::K12, "k12", "K-12"),
        (MeterScale::Ppm, "ppm", "PPM (EBU, 0 = −18 dBFS)"),
    ];

    pub fn from_id(id: &str) -> Option<MeterScale> {
        Self::ALL.iter().find(|(_, i, _)| i.eq_ignore_ascii_case(id)).map(|(s, _, _)| *s)
    }

    pub fn id(self) -> &'static str {
        Self::ALL.iter().find(|(s, _, _)| *s == self).map_or("peak", |(_, i, _)| i)
    }

    pub fn label(self) -> &'static str {
        Self::ALL.iter().find(|(s, _, _)| *s == self).map_or("Peak (dBFS)", |(_, _, l)| l)
    }

    /// The bar follows the RMS level, not the peak.
    pub fn rms_bar(self) -> bool {
        !matches!(self, MeterScale::Peak | MeterScale::PeakRms | MeterScale::Ppm)
    }

    /// The fall the scale has itself, dB a second, over the release preference (a PPM's).
    pub fn own_release_db_s(self) -> Option<f32> {
        (self == MeterScale::Ppm).then_some(24.0 / 2.8)
    }

    /// Where the scale's 0 sits, dBFS (`None`: numbered in dBFS).
    pub fn reference_db(self) -> Option<f32> {
        match self {
            MeterScale::Peak | MeterScale::Rms | MeterScale::PeakRms => None,
            MeterScale::Vu | MeterScale::Ppm => Some(-18.0),
            MeterScale::K20 => Some(-20.0),
            MeterScale::K14 => Some(-14.0),
            MeterScale::K12 => Some(-12.0),
        }
    }

    /// Where the bar turns yellow and red, dBFS.
    fn zones(self) -> (f32, f32) {
        match self.reference_db() {
            Some(r) => (r, (r + 4.0).min(-1.0)),
            None => (-12.0, -3.0),
        }
    }

    /// The marks: (dBFS, the number written there).
    fn marks(self) -> Vec<(f32, f32)> {
        match self.reference_db() {
            None => METER_MARKS.iter().map(|&d| (d, d)).collect(),
            Some(r) => [20.0, 12.0, 8.0, 4.0, 0.0, -4.0, -10.0, -20.0, -40.0]
                .into_iter()
                .map(|l| (r + l, l))
                .filter(|(d, _)| *d <= 0.0 && *d >= -80.0)
                .collect(),
        }
    }
}

/// The scale the meters draw with this frame (set once a frame from the preferences).
static METER_SCALE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Sets the scale every meter draws with from now on.
pub fn set_meter_scale(s: MeterScale) {
    let i = MeterScale::ALL.iter().position(|(x, _, _)| *x == s).unwrap_or(0);
    METER_SCALE.store(u8::try_from(i).unwrap_or(0), std::sync::atomic::Ordering::Relaxed);
}

/// The scale the meters draw with.
pub fn meter_scale_now() -> MeterScale {
    let i = usize::from(METER_SCALE.load(std::sync::atomic::Ordering::Relaxed));
    MeterScale::ALL.get(i).map_or(MeterScale::Peak, |(s, _, _)| *s)
}

/// The dB marks of a meter's scale, also ruled across its bar.
const METER_MARKS: [f32; 8] = [0.0, -5.0, -10.0, -15.0, -20.0, -30.0, -40.0, -60.0];

/// The bar of a [`meter`] drawn in `r`, below its clip light.
pub fn meter_bar(r: Rect) -> Rect {
    Rect::from_min_max(pos2(r.min.x + 1.0, r.min.y + 5.0), pos2(r.max.x - 1.0, r.max.y - 1.0))
}

/// The marks that fit on `bar`, at least 9 pt apart from the top down, with their heights.
/// Each is `(label, y)`: the number written there (dBFS, or from the scale's reference).
pub fn meter_marks(bar: Rect) -> impl Iterator<Item = (f32, f32)> {
    let mut last = f32::NEG_INFINITY;
    meter_scale_now().marks().into_iter().filter_map(move |(db, label)| {
        let y = bar.max.y - bar.height() * meter_pos(db);
        (y - last >= 9.0).then(|| {
            last = y;
            (label, y)
        })
    })
}

/// Vertical peak meter as Pro Tools draws it: a clip light above a bar that lights green, yellow
/// and red over dark tints of those zones, ruled at the scale's marks. Values are linear peaks.
pub fn meter(ui: &Ui, r: Rect, level: f32, hold: f32, clip: bool) {
    let t = Tokens::current();
    let p = ui.painter();
    p.rect_filled(Rect::from_min_max(r.min, pos2(r.max.x, r.min.y + 3.0)), 1.0, if clip { t.meter_red } else { t.meter_clip_off });
    p.rect_filled(Rect::from_min_max(pos2(r.min.x, r.min.y + 4.0), r.max), 0.0, t.meter_bg);
    let bar = meter_bar(r);
    let y = |pos: f32| bar.max.y - bar.height() * pos;
    let (a, rd) = meter_scale_now().zones();
    let (amber, red) = (meter_pos(a), meter_pos(rd));
    let zones = [(0.0, amber, t.meter_green), (amber, red, t.meter_yellow), (red, 1.0, t.meter_red)];
    let lit = level_pos(level);
    let unlit = if t.meter_bg.intensity() > 0.5 { 0.08 } else { 0.18 };
    let mut mesh = Mesh::default();
    for (lo, hi, color) in zones {
        let top = lit.clamp(lo, hi);
        quad(&mut mesh, Rect::from_x_y_ranges(bar.x_range(), y(top)..=y(lo)), [color; 4]);
        quad(&mut mesh, Rect::from_x_y_ranges(bar.x_range(), y(hi)..=y(top)), [color.gamma_multiply(unlit); 4]);
    }
    p.add(mesh);
    for (_, at) in meter_marks(bar).skip(1) {
        p.hline(bar.x_range(), p.round_to_pixel_center(at), Stroke::new(1.0, Color32::from_black_alpha(90)));
    }
    let held = level_pos(hold);
    if held > 0.01 {
        let color = zones.iter().find(|z| held <= z.1).map_or(t.meter_red, |z| z.2);
        p.rect_filled(Rect::from_x_y_ranges(bar.x_range(), y(held) - 1.0..=y(held) + 1.0), 0.0, color);
    }
}

/// The dB scale of a [`meter`] drawn in `r`, its numbers ending at `x`.
pub fn meter_scale(p: &Painter, r: Rect, x: f32) {
    let t = Tokens::current();
    let signed = meter_scale_now().reference_db().is_some();
    for (db, y) in meter_marks(meter_bar(r)) {
        let text = if signed && db > 0.0 {
            format!("+{db}")
        } else if signed {
            format!("{db}")
        } else {
            format!("{}", db.abs())
        };
        p.text(pos2(x - 3.0, y), Align2::RIGHT_CENTER, text, regular(8.0), t.text_dim);
        p.hline(x - 2.0..=x, y, Stroke::new(1.0, t.text_dim.gamma_multiply(0.7)));
    }
}

/// A linear peak → 0..1 meter position.
pub fn level_pos(v: f32) -> f32 {
    meter_pos(if v <= 1e-6 { -80.0 } else { 20.0 * v.log10() })
}

/// dB → 0..1 meter position (logarithmic-ish scale like hardware meters).
pub fn meter_pos(db: f32) -> f32 {
    if !db.is_finite() || db <= -80.0 {
        return 0.0;
    }
    if db >= 0.0 {
        return 1.0;
    }
    // -80..-40: bottom 10 %, -40..-20: 20 %, -20..0: 70 %.
    if db < -40.0 {
        (db + 80.0) / 40.0 * 0.1
    } else if db < -20.0 {
        0.1 + (db + 40.0) / 20.0 * 0.2
    } else {
        0.3 + (db + 20.0) / 20.0 * 0.7
    }
}

/// Clip gain fader taper: the top three quarters span -36..+36 dB evenly, the rest compresses to -144.
pub fn clip_gain_from_pos(pos: f32) -> f32 {
    let p = if pos.is_finite() { pos.clamp(0.0, 1.0) } else { 0.0 };
    if p >= 0.25 { -36.0 + (p - 0.25) / 0.75 * 72.0 } else { -36.0 - (1.0 - p / 0.25).powf(1.5) * 108.0 }
}

pub fn clip_gain_to_pos(db: f32) -> f32 {
    let db = if db.is_finite() { db.clamp(-144.0, 36.0) } else { -144.0 };
    if db >= -36.0 { 0.25 + (db + 36.0) / 72.0 * 0.75 } else { (1.0 - ((-36.0 - db) / 108.0).powf(1.0 / 1.5)) * 0.25 }
}

const FADER_CAP_H: f32 = 40.0;

/// The travel of a [`fader`] drawn in `r`: its cap's centre runs from the bottom (-inf) to the
/// top (+12 dB).
pub fn fader_slot(r: Rect) -> Rect {
    fader_slot_for(r, FADER_CAP_H)
}

/// [`fader_slot`] for a cap `cap_h` tall: at either end of the travel the cap's edge sits on `r`'s.
pub fn fader_slot_for(r: Rect, cap_h: f32) -> Rect {
    Rect::from_center_size(r.center(), vec2(4.0, (r.height() - cap_h).max(1.0)))
}

/// A fader: returns the new dB value when dragged. `db` in -144..12.
pub fn fader(ui: &mut Ui, r: Rect, db: f32, id: egui::Id) -> Option<f32> {
    let cap = vec2((r.width() * 0.4).clamp(16.0, 18.0), FADER_CAP_H);
    fader_with(ui, r, db, id, false, cap)
}

/// [`fader`] with a cream cap of size `cap` (Juke's strips), same taper and scale; the travel is
/// [`fader_slot_for`] the cap's height.
pub fn fader_cream(ui: &mut Ui, r: Rect, db: f32, id: egui::Id, cap: egui::Vec2) -> Option<f32> {
    fader_with(ui, r, db, id, true, cap)
}

fn fader_with(ui: &mut Ui, r: Rect, db: f32, id: egui::Id, cream: bool, cap_size: egui::Vec2) -> Option<f32> {
    let t = Tokens::current();
    let resp = ui.interact(r, id, Sense::click_and_drag());
    let p = ui.painter();
    let slot = fader_slot_for(r, cap_size.y);
    let cap_w = cap_size.x;
    p.rect_filled(slot, 2.0, t.fader_track);
    p.vline(slot.min.x + 0.5, slot.min.y + 1.0..=slot.max.y - 1.0, Stroke::new(1.0, Color32::from_black_alpha(120)));
    p.vline(slot.max.x + 0.5, slot.min.y + 2.0..=slot.max.y - 2.0, Stroke::new(1.0, Color32::from_white_alpha(18)));
    let numbers_x = slot.center().x - cap_w * 0.5 - 1.0;
    let mut last = f32::NEG_INFINITY;
    for mark in [12.0f32, 6.0, 0.0, -5.0, -10.0, -15.0, -20.0, -30.0, -40.0, -60.0] {
        let y = slot.max.y - slot.height() * soundcraft_model::fader_db_to_pos(mark);
        if slot.height() < 60.0 && mark != 0.0 {
            continue;
        }
        p.hline(slot.min.x - 6.0..=slot.min.x - 2.0, y, Stroke::new(1.0, t.text_dim.gamma_multiply(0.7)));
        if numbers_x - r.min.x >= 10.0 && y - last >= 9.0 {
            p.text(pos2(numbers_x, y), Align2::RIGHT_CENTER, format!("{}", mark.abs()), regular(8.0), t.text_dim);
            last = y;
        }
    }
    let pos = soundcraft_model::fader_db_to_pos(db);
    let y = slot.max.y - slot.height() * pos;
    let cap = Rect::from_center_size(pos2(slot.center().x, y), cap_size);
    p.rect_filled(cap.translate(vec2(0.0, 2.0)).expand(1.0), 4.0, Color32::from_black_alpha(80));
    let g = Color32::from_gray;
    let rgb = Color32::from_rgb;
    // (rim, face top, face middle, lower top, lower bottom, centre line)
    let (rim, top, mid, low_top, low_bottom, line) = if cream {
        (rgb(58, 46, 34), rgb(253, 248, 239), rgb(201, 187, 162), rgb(210, 195, 168), rgb(187, 170, 140), rgb(42, 34, 27))
    } else {
        (g(34), g(236), g(104), g(214), g(150), g(30))
    };
    p.rect_filled(cap, 3.0, rim);
    let face = cap.shrink(1.0);
    rounded_vgradient(p, face, 2.0, top, mid);
    vgradient(p, Rect::from_x_y_ranges(face.x_range(), y + 1.0..=face.max.y - 2.0), low_top, low_bottom);
    p.hline(face.min.x + 2.0..=face.max.x - 2.0, face.min.y + 1.5, Stroke::new(1.0, Color32::from_white_alpha(110)));
    p.hline(face.x_range(), y, Stroke::new(2.0, line));
    for (x, dx) in [(cap.min.x, 2.5), (cap.max.x, -2.5)] {
        p.add(egui::Shape::convex_polygon(vec![pos2(x, y - 3.0), pos2(x + dx, y), pos2(x, y + 3.0)], rim, Stroke::NONE));
    }
    if resp.double_clicked() || (resp.clicked() && ui.input(|i| i.modifiers.alt)) {
        return Some(0.0);
    }
    if resp.dragged() {
        let fine = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
        let dy = resp.drag_delta().y / slot.height() * if fine { 0.1 } else { 1.0 };
        let np = (pos - dy).clamp(0.0, 1.0);
        return Some(soundcraft_model::fader_pos_to_db(np).clamp(-144.0, 12.0));
    }
    None
}

pub fn db_text(db: f32) -> String {
    if db <= -143.9 { "-inf".into() } else { format!("{db:.1}") }
}
