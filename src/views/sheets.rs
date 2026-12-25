use super::plural;
use crate::actions;
use crate::library::db::Status;
use crate::state::{App, EditForm, Naming, Sheet};
use crate::theme::{Palette, RADIUS_CONTROL, face, tracked};
use crate::ui;
use rune::{El, TextEdit, col, row, text};

pub fn view(s: &App, sheet: &Sheet) -> El {
    match sheet {
        Sheet::Remove(ids) => remove(s, ids.len()),
        Sheet::Stats(id) => super::stats::sheet(s, *id),
        Sheet::BackupFailed(why) => backup_failed(s, why),
        Sheet::Name(naming, edit) => name(s, naming, edit),
        Sheet::Edit(form) => edit(s, form),
    }
}

fn title(words: impl Into<String>) -> El {
    text(words).font(tracked(face(20.0, 450.0, 26.0), -0.01)).color(Palette::day().ink)
}

fn buttons(s: &App, confirm: El) -> El {
    row().gap(12.0).justify_end().child(ui::button("cancel", "Cancel", s).on_press(|s: &mut App| s.sheet = None)).child(confirm.default_button())
}

fn remove(s: &App, count: usize) -> El {
    let p = Palette::day();
    let body = col().gap(8.0)
        .child(title(format!("Remove {}?", plural(count, "book", "books"))))
        .child(text("The files go to the Trash. Their highlights, notes and reading positions are deleted.").font(face(13.0, 400.0, 19.0)).color(p.ink).w_full().wrap());
    ui::sheet("remove", 420.0, body, buttons(s, ui::primary("confirm-remove", "Move to Trash").on_press(actions::remove)))
}

fn backup_failed(s: &App, why: &str) -> El {
    let p = Palette::day();
    let body = col().gap(8.0)
        .child(title("The backup failed"))
        .child(text(why).font(face(13.0, 400.0, 19.0)).color(p.ink).w_full().wrap_anywhere())
        .child(text("Your library is not changed. Ribbon tries again in ten minutes when the library has a repository on GitHub.").font(face(13.0, 400.0, 19.0)).color(p.label).w_full().wrap());
    let again = ui::primary("backup-again", "Try again").on_press(|s: &mut App| {
        s.sheet = None;
        if !s.back_up_soon() {
            actions::ask_backup(s);
        }
    });
    ui::sheet("backup-failed", 420.0, body, buttons(s, again))
}

fn name(s: &App, naming: &Naming, edit: &TextEdit) -> El {
    let (heading, hint, verb) = match naming {
        Naming::Shelf(_) => ("New shelf", "Name of the shelf", "Create shelf"),
        Naming::Search => ("Save this search", "Name of the search", "Save search"),
        Naming::Column => ("Add a column", "Name of the column", "Add column"),
        Naming::Backup => ("Back up to GitHub", "Name of the repository", "Create and back up"),
        Naming::Restore { books_only: false } => ("Restore from GitHub", "Name of the repository", "Restore"),
        Naming::Restore { books_only: true } => ("Import books from GitHub", "https://github.com/owner/repository", "Import books"),
    };
    let about = match naming {
        Naming::Backup => Some("Ribbon makes a private repository on your GitHub account, and keeps your books, highlights, notes and reading positions in it. After that it saves the library once a day. A press on Backup in the sidebar saves it at once."),
        Naming::Restore { books_only: false } => Some("Ribbon fetches the backup into the location you chose and opens it. Give the name of the repository, with its owner if it is not yours."),
        Naming::Restore { books_only: true } => Some("Ribbon fetches the books from the backup of another reader into the location you chose, with their shelves, covers and details. The highlights, notes, bookmarks, reading positions and statistics of that reader stay behind. Paste the link to the repository on GitHub."),
        _ => None,
    };
    let about = about.map(|words| text(words).font(face(13.0, 400.0, 19.0)).color(Palette::day().ink).w_full().wrap());
    let field = ui::field("name", hint, edit, hint, |s: &mut App| match &mut s.sheet {
        Some(Sheet::Name(_, edit)) => edit,
        _ => &mut s.search,
    });
    let field = row().child(field.autofocus());
    ui::sheet("name-sheet", 380.0, col().gap(20.0).child(col().gap(8.0).child(title(heading)).children(about)).child(field), buttons(s, ui::primary("confirm-name", verb).on_press(actions::confirm_name)))
}

fn form(s: &mut App) -> Option<&mut EditForm> {
    match &mut s.sheet {
        Some(Sheet::Edit(form)) => Some(form),
        _ => None,
    }
}

fn edit(s: &App, f: &EditForm) -> El {
    let p = Palette::day();
    let many = f.ids.len() > 1;
    let hint = if many { "Leave as it is" } else { "" };
    macro_rules! field {
        ($key:literal, $name:literal, $field:ident) => {
            ui::form_row($name, ui::field($key, $name, &f.$field, hint, |s: &mut App| match &mut s.sheet {
                Some(Sheet::Edit(form)) => &mut form.$field,
                _ => &mut s.search,
            }))
        };
    }
    let rating = row().gap(4.0).center_y().children((1..=5u8).map(|n| {
        let lit = f.rating.is_some_and(|r| r >= n);
        ui::focusable(ui::stars(1, if lit { p.ink } else { p.leader })).key(format!("rate-{n}")).role("button").label(plural(n.into(), "star", "stars")).checked(f.rating == Some(n)).padding(3.0)
            .radius(RADIUS_CONTROL).focus_ring(2.0, 0.0, p.ink)
            .on_press(move |s: &mut App| {
                if let Some(form) = form(s) {
                    form.rating = Some(if form.rating == Some(n) { 0 } else { n });
                }
            })
    }));
    let states = [(Status::None, "Not started"), (Status::Reading, "Reading"), (Status::Want, "Want to read"), (Status::Finished, "Finished")];
    let status = row().key("status").role("radiogroup").label("Status").gap(4.0).children(states.into_iter().map(|(status, name)| {
        ui::word(name, name, f.status == Some(status), &p).role("radio").checked(f.status == Some(status)).on_press(move |s: &mut App| {
            if let Some(form) = form(s) {
                form.status = Some(status);
            }
        })
    }));
    let mut fields = col().gap(10.0)
        .child(field!("edit-title", "Title", title))
        .child(field!("edit-author", "Author", author))
        .child(field!("edit-series", "Series", series))
        .child(field!("edit-number", "Number", number))
        .child(field!("edit-tags", "Tags", tags))
        .child(ui::form_row("Rating", rating))
        .child(ui::form_row("Status", status));
    for (i, (id, name, edit)) in f.columns.iter().enumerate() {
        let field = ui::field(format!("edit-column-{id}"), name, edit, hint, move |s: &mut App| match &mut s.sheet {
            Some(Sheet::Edit(form)) if i < form.columns.len() => &mut form.columns[i].2,
            _ => &mut s.search,
        });
        fields = fields.child(ui::form_row(name, field));
    }
    let heading = if many { format!("Edit {} books", f.ids.len()) } else { "Edit book".to_string() };
    let mut body = col().gap(20.0).child(title(heading));
    if many {
        body = body.child(text("An empty field leaves each book as it is.").font(face(12.0, 400.0, 16.0)).color(p.label));
    }
    ui::sheet("edit", 520.0, body.child(fields), buttons(s, ui::primary("confirm-edit", "Save").on_press(actions::save_edit)))
}
