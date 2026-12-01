//! The parts of the popup that don't touch GTK: reading the hardware
//! (`sysfs`) and the helper's reports (`reports`) into an `observation`,
//! deciding what a card says (`card`), when it shows (`tracker`) and on
//! which screen edge (`placement`).

pub mod card;
pub mod observation;
pub mod placement;
pub mod reports;
pub mod sysfs;
pub mod tracker;
