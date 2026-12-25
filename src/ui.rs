use crate::state::App;
use crate::theme::{self, Palette, RADIUS_CONTROL, RADIUS_SHEET, face, italic, tabular};
use rune::shape::{Area, FillRule, Path};
use rune::{Color, Current, Curve, Easing, El, LineCap, Pixels, PixelsWrap, ScrollSpec, Shape, TextEdit, Transition, Tx, canvas, col, el, row, text, text_input};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::OnceLock;

pub fn pressable(e: El) -> El {
    let curve = Curve::tween(0.15, Easing::EASE_OUT);
    focusable(e.press_scale(0.97).press_motion(curve, curve))
}

/// Only the keyboard moves the focus here. After a click, Space must still turn the page of the book.
pub fn focusable(e: El) -> El {
    e.focusable(true).keyboard_focus_only()
}

fn focus_ring(e: El, p: &Palette) -> El {
    e.focus_ring(2.0, 2.0, p.ink)
}

pub fn label(s: impl Into<String>, p: &Palette) -> El {
    text(s).font(face(13.0, 500.0, 16.0)).color(p.ink)
}

pub fn name(s: impl Into<String>, p: &Palette) -> El {
    text(s).font(face(13.0, 400.0, 16.0)).color(p.ink)
}

pub fn button(key: &'static str, title: impl Into<String>, s: &App) -> El {
    let p = Palette::day();
    let hover = s.hover == Some(key);
    let mut e = row().key(key).role("button").h(32.0).px(12.0).center_y().radius(RADIUS_CONTROL).fill(p.wall);
    for shadow in theme::raised(hover) {
        e = e.box_shadow(shadow);
    }
    let e = e.on_hover_change(move |s: &mut App, on, _| s.hover = on.then_some(key)).child(label(title, &p));
    focus_ring(pressable(e), &p)
}

pub fn primary(key: &'static str, title: impl Into<String>) -> El {
    let p = Palette::day();
    let e = row().key(key).role("button").h(32.0).px(12.0).center_y().radius(RADIUS_CONTROL).fill(p.ink).hover_fill(theme::rgb(0x2E2E2E));
    focus_ring(pressable(e.child(label(title, &p).color(p.wall))), &p)
}

pub fn word(key: &'static str, title: &str, on: bool, p: &Palette) -> El {
    let e = row().key(key).role("button").h(28.0).px(10.0).center_y().radius(RADIUS_CONTROL).hover_fill(p.plinth);
    let e = if on { e.fill(p.plinth) } else { e };
    focus_ring(pressable(e.child(label(title, p))), p)
}

pub fn segments<const N: usize>(key: &'static str, titles: [&'static str; N], chosen: usize, pick: fn(&mut App, usize)) -> El {
    let p = Palette::day();
    let mut track = row().key(key).role("radiogroup").padding(2.0).radius(RADIUS_CONTROL).fill(p.plinth);
    for (i, title) in titles.into_iter().enumerate() {
        let mut item = row().key(title).role("radio").checked(i == chosen).h(28.0).px(12.0).center_y().radius(4.0);
        if i == chosen {
            item = theme::raised(false).into_iter().fold(item.fill(p.wall), El::box_shadow);
        }
        let ink = if i == chosen { p.ink } else { p.label };
        track = track.child(focus_ring(focusable(item).on_press(move |s: &mut App| pick(s, i)).child(label(title, &p).color(ink)), &p));
    }
    track
}

const LEADER_DOT: usize = 2;
const LEADER_STEP: usize = 4;

fn leader_tile(color: Color) -> Pixels {
    const SCALE: usize = 2;
    const W: usize = LEADER_STEP * SCALE;
    const DOT: usize = LEADER_DOT * SCALE;
    const RADIUS: f32 = DOT as f32 / 2.0;
    let key = [color.r.to_bits(), color.g.to_bits(), color.b.to_bits(), color.a.to_bits()];
    thread_local! {
        static TILES: RefCell<HashMap<[u32; 4], Pixels>> = RefCell::new(HashMap::new());
    }
    TILES.with_borrow_mut(|tiles| {
        if let Some(px) = tiles.get(&key) {
            return px.clone();
        }
        let srgb = |v: f32| (rune::color::srgb_encode(v.clamp(0.0, 1.0)) * 255.0).round().clamp(0.0, 255.0) as u8;
        let (r, g, b) = (srgb(color.r), srgb(color.g), srgb(color.b));
        let alpha_base = color.a.clamp(0.0, 1.0);
        let mut rgba = vec![0u8; W * DOT * 4];
        for py in 0..DOT {
            let dy = py as f32 + 0.5 - RADIUS;
            for px in 0..DOT {
                let dx = px as f32 + 0.5 - RADIUS;
                let dist = (dx * dx + dy * dy).sqrt();
                let cov = (RADIUS - dist + 0.5).clamp(0.0, 1.0);
                let a = (cov * alpha_base * 255.0).round() as u8;
                if a > 0 {
                    let off = (py * W + px) * 4;
                    rgba[off] = r;
                    rgba[off + 1] = g;
                    rgba[off + 2] = b;
                    rgba[off + 3] = a;
                }
            }
        }
        let pixels = Pixels::new();
        pixels.set(W as u32, DOT as u32, rgba);
        tiles.insert(key, pixels.clone());
        pixels
    })
}

pub fn leader(p: &Palette) -> El {
    let dots = el().pin(Some(0.0), Some(6.0), Some(0.0), None).h(LEADER_DOT as f32)
        .pixels_wrap(&leader_tile(p.leader), [0.0, 0.0, LEADER_STEP as f32, LEADER_DOT as f32], PixelsWrap::Repeat);
    el().grow(1.0).h(8.0).min_w(0.0).clip_soft(0.0).child(dots)
}

pub fn tick() -> El {
    el().absolute(-12.0, 8.0).size(3.0, 16.0).fill(theme::ribbon()).corners([0.0, 2.0, 2.0, 0.0])
}

pub fn nav_row(key: String, name: &str, count: String, here: bool, p: &Palette) -> El {
    let e = row().key(key).role("link").h(32.0).px(8.0).gap(8.0).center_y().radius(RADIUS_CONTROL)
        .child(self::name(name, p).truncate())
        .child(leader(p))
        .child(text(count).font(tabular(face(12.0, 400.0, 16.0))).color(p.label));
    let e = if here { theme::raised(false).into_iter().fold(e.fill(p.segment), El::box_shadow).child(tick()).current(Current::True) } else { e.hover_fill(p.hover()) };
    e.focusable(true).focus_ring(2.0, -2.0, p.ink)
}

fn cached_path(slot: &'static OnceLock<Path>, svg: &str) -> &'static Path {
    slot.get_or_init(|| Path::from_svg(svg))
}

pub fn search_icon(color: Color) -> El {
    static PATH: OnceLock<Path> = OnceLock::new();
    let path = cached_path(&PATH, "M2.8 7a4.2 4.2 0 1 0 8.4 0a4.2 4.2 0 1 0 -8.4 0M10.2 10.2l3 3");
    canvas(Shape::new().view_box(16.0, 16.0).stroke_path(path, 1.4, LineCap::Round, color)).size(16.0, 16.0)
}

pub fn chevron(color: Color) -> El {
    static PATH: OnceLock<Path> = OnceLock::new();
    let path = cached_path(&PATH, "M3 4.5l3 3 3-3");
    canvas(Shape::new().view_box(12.0, 12.0).stroke_path(path, 1.4, LineCap::Round, color)).size(12.0, 12.0)
}

pub fn fold_mark(folded: bool, color: Color) -> El {
    static CLOSED: OnceLock<Path> = OnceLock::new();
    static OPEN: OnceLock<Path> = OnceLock::new();
    let path = if folded { cached_path(&CLOSED, "M4.5 3l3 3-3 3") } else { cached_path(&OPEN, "M3 4.5l3 3 3-3") };
    canvas(Shape::new().view_box(12.0, 12.0).stroke_path(path, 1.4, LineCap::Round, color)).size(12.0, 12.0)
}

pub fn back_arrow(color: Color) -> El {
    static PATH: OnceLock<Path> = OnceLock::new();
    let path = cached_path(&PATH, "M9.5 3.5L5 8l4.5 4.5");
    canvas(Shape::new().view_box(16.0, 16.0).stroke_path(path, 1.4, LineCap::Round, color)).size(16.0, 16.0)
}

pub fn forward_arrow(color: Color) -> El {
    static PATH: OnceLock<Path> = OnceLock::new();
    let path = cached_path(&PATH, "M6.5 3.5L11 8l-4.5 4.5");
    canvas(Shape::new().view_box(16.0, 16.0).stroke_path(path, 1.4, LineCap::Round, color)).size(16.0, 16.0)
}

pub fn cross(color: Color) -> El {
    static PATH: OnceLock<Path> = OnceLock::new();
    let path = cached_path(&PATH, "M4 4l6 6M10 4l-6 6");
    canvas(Shape::new().view_box(14.0, 14.0).stroke_path(path, 1.4, LineCap::Round, color)).size(14.0, 14.0)
}

pub fn search_field(key: &'static str, edit: &TextEdit, hint: &'static str, width: f32, bind: fn(&mut App) -> &mut TextEdit) -> El {
    let p = Palette::day();
    let input = text_input(edit, face(13.0, 400.0, 16.0)).key(format!("{key}-input")).label(hint).placeholder(hint, p.label).color(p.ink)
        .grow(1.0).min_w(0.0).single_line().on_edit(bind);
    let mut field = row().key(key).w(width).h(32.0).pl(34.0).pr(10.0).center_y().radius(RADIUS_CONTROL).fill(p.wall)
        .box_shadow(theme::inner_edge(p.field_edge()))
        .focus_within_ring(2.0, 2.0, p.ink)
        .child(input)
        .child(search_icon(p.label).absolute(10.0, 8.0));
    if !edit.text.is_empty() {
        let clear = focusable(el().key(format!("{key}-clear")).role("button").label("Clear").child(cross(p.label))).radius(RADIUS_CONTROL).focus_ring(2.0, 0.0, p.ink);
        field = field.child(clear.preserve_focus_on_press(true).on_press_tx(move |s: &mut App, tx: &mut Tx| {
            bind(s).clear();
            tx.focus(format!("{key}-input"), false);
        }));
    }
    field
}

pub fn field(key: impl Into<String>, name: &str, edit: &TextEdit, hint: &str, bind: impl for<'a> Fn(&'a mut App) -> &'a mut TextEdit + 'static) -> El {
    let p = Palette::day();
    let input = text_input(edit, face(13.0, 400.0, 16.0)).key(key).label(name).placeholder(hint, p.label).color(p.ink).grow(1.0).min_w(0.0).single_line().on_edit(bind);
    row().grow(1.0).h(32.0).px(12.0).center_y().radius(RADIUS_CONTROL).fill(p.wall).box_shadow(theme::inner_edge(p.field_edge())).focus_within_ring(2.0, 2.0, p.ink).child(input)
}

pub fn checkbox(on: bool) -> El {
    static CHECK: OnceLock<Path> = OnceLock::new();
    let p = Palette::day();
    let e = row().size(14.0, 14.0).radius(3.0).center();
    if !on {
        return e.box_shadow(theme::check_edge());
    }
    let check = Shape::new().view_box(10.0, 10.0).stroke_path(cached_path(&CHECK, "M2 5.2l2 2 4-4.4"), 1.6, LineCap::Round, p.wall);
    e.fill(p.ink).child(canvas(check).size(10.0, 10.0))
}

pub fn stars(count: u8, color: Color) -> El {
    static STAR: OnceLock<Area> = OnceLock::new();
    let area = STAR.get_or_init(|| Area::new(&Path::from_svg("M6 .9l1.5 3.3 3.6.4-2.7 2.4.8 3.6L6 8.7 2.8 10.6l.8-3.6L.9 4.6l3.6-.4z"), FillRule::NonZero));
    row().gap(1.0).center_y().children((0..count).map(|_| canvas(Shape::new().view_box(12.0, 12.0).fill_area(area, color)).size(11.0, 11.0)))
}

pub fn floating_bar(key: &'static str) -> El {
    let bar = row().key(key).padding(3.0).center_y().radius(8.0).fill(Palette::day().ink);
    theme::floating().into_iter().fold(bar, El::box_shadow)
        .transition(Transition::scale(0.97).combined(Transition::opacity()))
        .transition_motion(Curve::tween(0.15, Easing::EASE_OUT), Curve::tween(0.12, Easing::EASE_OUT))
}

pub fn bar_item(key: &'static str, title: &str) -> El {
    let p = Palette::day();
    let e = row().key(key).role("button").h(28.0).px(10.0).center_y().radius(5.0).hover_fill(theme::rgb(0x3A3A3A));
    pressable(e).focus_ring(2.0, -2.0, p.wall).child(label(title, &p).color(p.wall))
}

/// The body scrolls if the window is too low for it. The buttons always stay in view.
pub fn sheet(key: &'static str, width: f32, body: El, buttons: El) -> El {
    let p = Palette::day();
    // The scroll area cuts off what is outside it, so it has room for the focus rings.
    let body = col().child(body.pt(SHEET_PAD).pb(4.0).px(SHEET_PAD)).shrink().min_h(0.0).scroll(ScrollSpec::default()).scroll_margin(16.0);
    let card = col().key(key).w(width).pb(SHEET_PAD).gap(16.0).shrink().min_h(0.0).radius(RADIUS_SHEET).fill(p.wall).child(body).child(buttons.px(SHEET_PAD));
    dialog(card, |s: &mut App| s.sheet = None)
}

const SHEET_PAD: f32 = 28.0;

pub fn dialog(card: El, dismiss: fn(&mut App)) -> El {
    let card = theme::sheet().into_iter().fold(card.continuous_corners(), El::box_shadow)
        .transition(Transition::scale(0.97).combined(Transition::opacity()))
        .transition_motion(Curve::tween(0.15, Easing::EASE_OUT), Curve::tween(0.12, Easing::EASE_OUT))
        // After a click on a button, the typed text still goes into the same field.
        .preserve_focus_on_press(true)
        .modal(true, dismiss);
    col().key("scrim").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).padding(24.0).center().fill(theme::scrim()).child(card)
}

pub fn form_row(name: &str, control: El) -> El {
    let p = Palette::day();
    row().gap(16.0).center_y().child(text(name).font(italic(12.0, 16.0)).color(p.label).w(88.0)).child(control)
}
