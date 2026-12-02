//! The data and the pure rules over it, with no I/O and no UI toolkit: one
//! reading of the machine (`observation`), what is plugged in over time and
//! what changed (`inventory`), what a card says (`card`), when it shows
//! (`tracker`), where (`placement`: which monitors and screen edge), how the
//! cards on an edge stack and move (`stack`), and whether the cards can blur
//! what is behind them (`backdrop`).

pub mod backdrop;
pub mod card;
#[cfg(test)]
mod fixtures;
pub mod inventory;
pub mod observation;
pub mod placement;
pub mod stack;
pub mod tracker;
