//! The controls in each of their states, side by side, as the "States and behaviour" board
//! draws them. A scene for checking the controls against that board; the app never opens it.

use crate::state::App;
use crate::theme::{self, Palette, face, italic, tracked};
use crate::ui;
use rune::{El, TextEdit, col, row, text};

pub fn view(s: &App) -> El {
    let p = Palette::day();
    let caption = |words: &str| text(words).font(italic(12.0, 16.0)).color(p.label);
    let sample = |control: El, words: &str| col().gap(10.0).items_start().child(control).child(caption(words));
    let section = |name: &str, samples: Vec<El>| {
        col().gap(16.0).pb(28.0).border_sides([0.0, 0.0, 1.0, 0.0], p.hairline).border_layout()
            .child(text(name).font(face(13.0, 600.0, 16.0)).color(p.ink))
            .child(row().gap(28.0).items_start().children(samples))
    };
    // A control shows its focus ring only to the keyboard, so the sheet draws the ring itself.
    let focused = |control: El| control.box_shadow(theme::ring(2.0, p.wall)).box_shadow(theme::ring(4.0, p.ink));
    let field = |edit: &TextEdit| ui::search_field("field", edit, "Search your library", 200.0, |s| &mut s.search);
    let nav = |hover: bool, here: bool| {
        let line = ui::nav_row("row".into(), "Sea stories", "6".into(), here, &p);
        let line = if hover { line.fill(p.hover()) } else { line };
        col().w(180.0).h(44.0).px(12.0).justify_center().radius(theme::RADIUS_CONTROL).fill(p.plinth).child(line)
    };
    let (empty, typed) = (TextEdit::new(""), TextEdit::new("tag:sea"));
    col().key("states").w(640.0).ml(56.0).mt(56.0).gap(28.0)
        .child(col().gap(6.0)
            .child(text("States and behaviour").font(tracked(face(30.0, 500.0, 36.0), -0.01)).color(p.ink))
            .child(text("What a still frame can’t show, with the numbers for the build.").font(face(15.0, 400.0, 24.0)).color(p.label)))
        .child(section("Button", vec![
            sample(ui::button("rest", "Add books", s), "Rest"),
            sample(ui::button("hover", "Add books", s), "Hover"),
            sample(ui::button("pressed", "Add books", s), "Pressed, 97%"),
            sample(focused(ui::button("focus", "Add books", s)), "Key focus"),
            sample(ui::button("off", "Add books", s).opacity(0.4), "Off"),
        ]))
        .child(section("Main action", vec![
            sample(ui::primary("main-rest", "Continue"), "Rest"),
            sample(ui::primary("main-hover", "Continue").fill(theme::rgb(0x2E2E2E)), "Hover"),
            sample(ui::primary("main-pressed", "Continue"), "Pressed, 97%"),
            sample(focused(ui::primary("main-focus", "Continue")), "Key focus"),
            sample(ui::primary("main-working", "Copying 3 of 12…").opacity(0.55), "Working"),
        ]))
        .child(section("Field", vec![sample(field(&empty), "Rest"), sample(focused(field(&empty)), "Key focus"), sample(field(&typed), "Typed, with clear")]))
        .child(section("Sidebar row", vec![sample(nav(false, false), "Rest"), sample(nav(true, false), "Hover"), sample(nav(false, true), "You are here")]))
}
