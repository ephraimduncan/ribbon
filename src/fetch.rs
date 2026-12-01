use crate::library::db::BookRow;
use crate::state::App;
use rune::{El, Waker, el};

pub struct Fetch;

impl Fetch {
    pub fn start(_books: Vec<BookRow>, _waker: Option<Waker>, _demo: bool) -> Fetch {
        Fetch
    }
}

pub fn view(_s: &App) -> El {
    el()
}

pub fn poll(_s: &mut App) -> bool {
    false
}

pub fn on_key(_s: &mut App, _event: &rune::KeyEvent) -> bool {
    false
}
