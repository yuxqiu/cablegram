//! The data and the pure rules over it, with no I/O and no GTK: one
//! reading of the machine (`observation`), what a card says (`card`), when
//! it shows (`tracker`), where (`placement`: which monitors and screen
//! edge), and whether the cards can blur what is behind them (`backdrop`).

pub mod backdrop;
pub mod card;
pub mod observation;
pub mod placement;
pub mod tracker;
