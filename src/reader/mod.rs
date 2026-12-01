pub mod lines;
pub mod view;

use crate::book::Book;
use crate::library::Library;
use crate::library::db::{BookRow, Place};

pub struct Reader {
    pub row: BookRow,
    pub book: Book,
    pub place: Place,
}

impl Reader {
    pub fn new(_lib: &Library, row: BookRow, book: Book, place: Place) -> Reader {
        Reader { row, book, place }
    }
}
