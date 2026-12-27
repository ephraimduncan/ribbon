use crate::state::App;
use crate::theme::{self, Palette, RADIUS_CONTROL, face, italic, tabular, tracked};
use crate::ui;
use rune::{El, FileDialogOptions, Tx, col, row, text};

pub fn view(s: &App) -> El {
    let p = Palette::day();
    let busy = s.is_restoring();
    let idle = |e: El| if busy { e.opacity(0.55).inert() } else { e };
    let files = if cfg!(target_os = "macos") { "Finder" } else if cfg!(windows) { "File Explorer" } else { "the file manager" };
    let intro = col().gap(14.0)
        .child(text("Your library is a folder.").font(tracked(face(30.0, 400.0, 36.0), -0.015)).color(p.ink))
        .child(text(format!("Open a book from anywhere and Ribbon copies it here. The original stays where it was. A shelf is a folder: make one in the app or in {files}, and it shows up in both.")).font(face(15.0, 400.0, 24.0)).color(p.ink).w_full().wrap());
    let path = row().key("location").grow(1.0).min_w(0.0).h(32.0).px(12.0).center_y().radius(RADIUS_CONTROL).fill(p.wall).box_shadow(theme::inner_edge(p.field_edge()))
        .child(text(s.tilde(&s.location)).font(face(13.0, 400.0, 16.0)).color(p.ink).truncate_middle());
    let choose = ui::button("choose", "Choose…", s).on_press_tx(|_: &mut App, tx: &mut Tx| {
        let options = FileDialogOptions { title: "Choose where the library goes".into(), ..Default::default() };
        tx.open_folder(options, |s: &mut App, picked, _| {
            match picked {
                Ok(Some(folder)) => s.choose_location(folder),
                Ok(None) => {}
                Err(e) => s.notice = Some(format!("Could not show the folders: {e}")),
            }
        });
    });
    let location = col().gap(8.0)
        .child(text("Location").font(italic(12.0, 16.0)).color(p.label))
        .child(row().gap(12.0).child(path).child(idle(choose)));
    let hint = match s.incoming.len() {
        0 => "Opens EPUB, MOBI, AZW3 and FB2.".into(),
        n => format!("Ribbon adds {} when the library is open.", super::plural(n, "book", "books")),
    };
    let create = row().gap(16.0).center_y()
        .child(idle(ui::primary("create", "Create library").default_button().on_press(App::create_library)))
        .child(text(hint).font(face(12.0, 400.0, 16.0)).color(p.label));
    let foot = col().items_start().pin(Some(54.0), None, None, Some(28.0))
        .child(idle(ui::word("import", "Import books from another library…", false, &p).on_press(|s: &mut App| crate::actions::ask_restore(s, true))))
        .child(idle(ui::word("restore", "Restore a backup from GitHub…", false, &p).on_press(|s: &mut App| crate::actions::ask_restore(s, false))));
    let mut left = col().w(520.0).h_full().px(64.0).gap(28.0).justify_center().child(intro).child(location).child(create).child(foot);
    if let Some(notice) = &s.notice {
        left = left.child(text(notice).font(face(12.0, 400.0, 16.0)).color(theme::ribbon()).w_full().wrap_anywhere());
    }
    row().key("first-run").w_full().h_full().fill(p.wall).child(left).child(folder(&p))
}

fn folder(p: &Palette) -> El {
    let name = |indent: f32, title: &str| row().h(28.0).pl(indent).center_y().child(text(title).font(face(13.0, 500.0, 16.0)).color(p.ink));
    let file = |indent: f32, title: &str, size: &str| {
        row().h(28.0).pl(indent).gap(8.0).center_y()
            .child(text(title).font(face(13.0, 400.0, 16.0)).color(p.ink))
            .child(ui::leader(p))
            .child(text(size).font(tabular(face(12.0, 400.0, 16.0))).color(p.label))
    };
    let tree = col()
        .child(name(0.0, "Ribbon"))
        .child(name(20.0, "Sea stories"))
        .child(file(40.0, "Moby-Dick, Herman Melville.epub", "1.2 MB"))
        .child(file(40.0, "Heart of Darkness, Joseph Conrad.azw3", "310 KB"))
        .child(name(20.0, "The Russians"))
        .child(file(40.0, "Anna Karenina, Leo Tolstoy.mobi", "2.1 MB"))
        .child(file(40.0, "Crime and Punishment, Fyodor Dostoevsky.mobi", "1.4 MB"))
        .child(name(20.0, "Unshelved"))
        .child(file(40.0, "Middlemarch, George Eliot.mobi", "1.9 MB"))
        .child(file(20.0, "library.db", "3.1 MB"));
    col().grow(1.0).min_w(0.0).h_full().px(48.0).gap(16.0).justify_center().fill(p.plinth)
        .child(tree)
        .child(text("library.db holds your highlights, notes, reading positions and metadata.").font(italic(12.0, 16.0)).color(p.label))
}
