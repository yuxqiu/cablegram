//! Where the cards go: which monitors show them, and which screen edge each
//! receptacle's cards take.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use serde::Deserialize;

use crate::model::observation::{Receptacle, ReceptacleName, SideFacts};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(try_from = "String")]
pub enum Side {
    Left,
    Right,
}

impl TryFrom<String> for Side {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        s.parse()
    }
}

impl FromStr for Side {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "left" => Ok(Side::Left),
            "right" => Ok(Side::Right),
            other => Err(format!("side must be left or right, not {other:?}")),
        }
    }
}

/// Which monitors show the cards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Monitors {
    /// Every connected monitor: a card shows wherever the user looks, such
    /// as on a monitor that was just plugged in.
    All,
    /// Only the monitors with these connector names (e.g. `eDP-1`).
    Named(BTreeSet<String>),
}

impl Monitors {
    /// Whether a monitor with connector name `connector` (unknown: `None`)
    /// shows the cards.
    pub fn includes(&self, connector: Option<&str>) -> bool {
        match self {
            Monitors::All => true,
            Monitors::Named(names) => connector.is_some_and(|name| names.contains(name)),
        }
    }
}

/// The side a receptacle takes when neither the user nor its firmware
/// gives one: the user's choice ("Sides are permissive",
/// docs/DECISIONS.md).
pub const DEFAULT_SIDE: Side = Side::Left;

/// The screen edge of each receptacle of a reading (`resolve_sides`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sides(BTreeMap<Receptacle, Side>);

impl Sides {
    /// The side of `receptacle`; `DEFAULT_SIDE` for one the reading didn't
    /// have.
    pub fn side(&self, receptacle: &Receptacle) -> Side {
        self.0.get(receptacle).copied().unwrap_or(DEFAULT_SIDE)
    }
}

/// The user's sides by receptacle name, from the command line and from the
/// config file. They stay apart until a reading gives a USB socket's two
/// names, so that the command line wins by either name.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SideChoices {
    pub command_line: BTreeMap<ReceptacleName, Side>,
    pub config_file: BTreeMap<ReceptacleName, Side>,
}

/// Each receptacle's side, from `receptacles` (`Observation::receptacles`):
/// the command line's choice, else the config file's, each by the
/// receptacle's own name, else by its peer's (the other half of a USB
/// socket); else the firmware's side, else `DEFAULT_SIDE`. A choice for a
/// name no receptacle has is kept for when one appears, such as a socket on
/// a dock's own controller.
pub fn resolve_sides<'a>(
    receptacles: impl IntoIterator<Item = (Receptacle, SideFacts<'a>)>,
    choices: &SideChoices,
) -> Sides {
    let sides = receptacles
        .into_iter()
        .map(|(receptacle, facts)| {
            let name = receptacle.name();
            let side = [&choices.command_line, &choices.config_file]
                .into_iter()
                .find_map(|layer| {
                    layer
                        .get(&name)
                        .or_else(|| facts.peer.and_then(|peer| layer.get(peer)))
                })
                .copied()
                .or(facts.firmware_side)
                .unwrap_or(DEFAULT_SIDE);
            (receptacle, side)
        })
        .collect();
    Sides(sides)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::observation::{Observation, PortName, SocketFacts, TypeCPort, UsbSocket};

    fn port(name: &str) -> Receptacle {
        Receptacle::TypeC(PortName(name.into()))
    }

    fn socket(name: &str) -> Receptacle {
        Receptacle::Usb(UsbSocket(name.into()))
    }

    fn name(name: &str) -> ReceptacleName {
        ReceptacleName(name.into())
    }

    /// A reading with the Type-C ports named, with their firmware sides
    /// (none for "center" or "unknown", `input::sysfs`).
    fn firmware(entries: &[(&str, Option<Side>)]) -> Observation {
        let mut observation = Observation::default();
        for (p, v) in entries {
            let port = TypeCPort {
                plugged: false,
                firmware_side: *v,
            };
            observation
                .typec_ports
                .insert(PortName(p.to_string()), port);
        }
        observation
    }

    /// `observation` with a USB 3 socket: usb3-port6, paired with
    /// usb4-port1.
    fn with_socket(mut observation: Observation, side: Option<Side>) -> Observation {
        let facts = SocketFacts {
            peer: Some(name("usb4-port1")),
            firmware_side: side,
        };
        observation
            .sockets
            .insert(UsbSocket("usb3-port6".into()), facts);
        observation
    }

    fn resolve(observation: &Observation, choices: &SideChoices) -> Sides {
        resolve_sides(observation.receptacles(), choices)
    }

    fn choices(entries: &[(&str, Side)]) -> BTreeMap<ReceptacleName, Side> {
        entries.iter().map(|(n, s)| (name(n), *s)).collect()
    }

    /// Choices from the config file only.
    fn overrides(entries: &[(&str, Side)]) -> SideChoices {
        SideChoices {
            config_file: choices(entries),
            ..SideChoices::default()
        }
    }

    #[test]
    fn a_choice_wins_over_the_firmware_side() {
        let fw = firmware(&[("port0", Some(Side::Left)), ("port1", Some(Side::Left))]);
        let sides = resolve(&fw, &overrides(&[("port1", Side::Right)]));
        assert_eq!(sides.side(&port("port0")), Side::Left);
        assert_eq!(sides.side(&port("port1")), Side::Right);
    }

    #[test]
    fn monitors_are_all_or_the_named_ones() {
        assert!(Monitors::All.includes(Some("DP-3")));
        assert!(Monitors::All.includes(None));
        let laptop = Monitors::Named(BTreeSet::from(["eDP-1".to_string()]));
        assert!(laptop.includes(Some("eDP-1")));
        assert!(!laptop.includes(Some("DP-3")));
        assert!(!laptop.includes(None));
    }

    #[test]
    fn without_a_usable_side_a_receptacle_takes_the_default() {
        let fw = with_socket(firmware(&[("port0", None), ("port1", None)]), None);
        let sides = resolve(&fw, &SideChoices::default());
        for receptacle in [port("port0"), port("port1"), socket("usb3-port6")] {
            assert_eq!(sides.side(&receptacle), DEFAULT_SIDE);
        }
        // Nor does one the reading didn't have need one.
        assert_eq!(sides.side(&port("port2")), DEFAULT_SIDE);
    }

    #[test]
    fn a_choice_for_a_receptacle_that_is_not_there_is_kept_for_when_it_is() {
        let choices = overrides(&[("port2", Side::Right)]);
        let sides = resolve(&firmware(&[("port0", Some(Side::Left))]), &choices);
        assert_eq!(sides.side(&port("port0")), Side::Left);
        let later = resolve(
            &firmware(&[("port0", Some(Side::Left)), ("port2", None)]),
            &choices,
        );
        assert_eq!(later.side(&port("port2")), Side::Right);
    }

    #[test]
    fn a_socket_takes_a_side_set_by_either_name_its_own_first() {
        let fw = with_socket(firmware(&[]), Some(Side::Left));
        assert_eq!(
            resolve(&fw, &SideChoices::default()).side(&socket("usb3-port6")),
            Side::Left
        );
        for name in ["usb3-port6", "usb4-port1"] {
            let sides = resolve(&fw, &overrides(&[(name, Side::Right)]));
            assert_eq!(sides.side(&socket("usb3-port6")), Side::Right);
        }
        let both = overrides(&[("usb3-port6", Side::Right), ("usb4-port1", Side::Left)]);
        assert_eq!(resolve(&fw, &both).side(&socket("usb3-port6")), Side::Right);
    }

    #[test]
    fn the_command_line_wins_over_the_file_by_either_name() {
        let fw = with_socket(firmware(&[]), None);
        for (in_file, on_command_line) in
            [("usb3-port6", "usb4-port1"), ("usb4-port1", "usb3-port6")]
        {
            let choices = SideChoices {
                command_line: choices(&[(on_command_line, Side::Right)]),
                config_file: choices(&[(in_file, Side::Left)]),
            };
            let side = resolve(&fw, &choices).side(&socket("usb3-port6"));
            assert_eq!(
                side,
                Side::Right,
                "file {in_file}, command line {on_command_line}"
            );
        }
    }
}
