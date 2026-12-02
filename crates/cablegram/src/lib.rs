//! The parts of the popup that don't touch the screen: the `model` (the data
//! and the pure rules over it), the `input` that reads the machine into it,
//! and the user's `settings` (command line over config file). The binary adds
//! the `view` (iced on iced_exwlshell) and wires them together in `main.rs`.

pub mod input;
pub mod model;
pub mod settings;
