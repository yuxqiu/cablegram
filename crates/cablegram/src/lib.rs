//! The parts of the popup that don't touch GTK: reading the hardware
//! (`sysfs_source`) into an `observation`, deciding what a card says
//! (`card`), when it shows (`tracker`) and on which screen edge
//! (`placement`).

pub mod card;
pub mod observation;
pub mod placement;
pub mod sysfs_source;
pub mod tracker;
