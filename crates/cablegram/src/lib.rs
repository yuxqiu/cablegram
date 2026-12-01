//! The parts of the popup that don't touch GTK: the `model` (the data and
//! the pure rules over it) and the `input` that reads the machine into it.
//! The binary adds the `view` (GTK) and wires them together in `main.rs`.

pub mod input;
pub mod model;
