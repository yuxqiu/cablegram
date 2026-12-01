//! Where the cards go: which monitors show them, and which screen edge each
//! port's card takes.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use serde::Deserialize;

use crate::model::observation::PortName;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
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

#[derive(Debug, PartialEq, Eq)]
pub enum SideError {
    /// A port with no usable side. The firmware's `physical_location` is
    /// often placeholder data (docs/DECISIONS.md), so the user is asked.
    Unknown {
        port: PortName,
        firmware_says: Option<String>,
    },
    /// A side was given for a port this machine doesn't have.
    NoSuchPort(PortName),
}

impl fmt::Display for SideError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SideError::Unknown {
                port,
                firmware_says,
            } => {
                match firmware_says {
                    Some(value) => {
                        write!(f, "{port}: firmware gives horizontal_position {value:?}")?
                    }
                    None => write!(f, "{port}: firmware gives no physical_location")?,
                }
                write!(
                    f,
                    "; pass --side {port}=left or --side {port}=right, or set {port} under \
                     [sides] in the config file (Home Manager: services.cablegram.sides.{port})"
                )
            }
            SideError::NoSuchPort(port) => {
                write!(
                    f,
                    "a side is set for {port}, but there is no /sys/class/typec/{port}"
                )
            }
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

/// The screen edge of every port present at startup. Sides are resolved
/// once; a port that appears later has none (`Sides::unplaced`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sides(BTreeMap<PortName, Side>);

impl Sides {
    pub fn side(&self, port: &PortName) -> Option<Side> {
        self.0.get(port).copied()
    }

    /// The first of `ports` that has no side, if any.
    pub fn unplaced<'a>(
        &self,
        ports: impl IntoIterator<Item = &'a PortName>,
    ) -> Option<&'a PortName> {
        ports.into_iter().find(|port| !self.0.contains_key(*port))
    }
}

/// Each port's side: the user's choice where given, else the firmware's
/// `physical_location/horizontal_position` when it is `left` or `right`.
pub fn resolve_sides(
    firmware: &BTreeMap<PortName, Option<String>>,
    overrides: &BTreeMap<PortName, Side>,
) -> Result<Sides, SideError> {
    if let Some(port) = overrides.keys().find(|port| !firmware.contains_key(port)) {
        return Err(SideError::NoSuchPort(port.clone()));
    }
    firmware
        .iter()
        .map(|(port, position)| {
            let side = overrides
                .get(port)
                .copied()
                .or_else(|| position.as_deref().and_then(|v| v.parse().ok()))
                .ok_or_else(|| SideError::Unknown {
                    port: port.clone(),
                    firmware_says: position.clone(),
                })?;
            Ok((port.clone(), side))
        })
        .collect::<Result<_, _>>()
        .map(Sides)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(name: &str) -> PortName {
        PortName(name.into())
    }

    fn firmware(entries: &[(&str, Option<&str>)]) -> BTreeMap<PortName, Option<String>> {
        entries
            .iter()
            .map(|(p, v)| (port(p), v.map(String::from)))
            .collect()
    }

    #[test]
    fn firmware_side_is_the_default_and_overrides_win() {
        let fw = firmware(&[("port0", Some("left")), ("port1", Some("left"))]);
        let overrides = BTreeMap::from([(port("port1"), Side::Right)]);
        let sides = resolve_sides(&fw, &overrides).unwrap();
        assert_eq!(sides.side(&port("port0")), Some(Side::Left));
        assert_eq!(sides.side(&port("port1")), Some(Side::Right));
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
    fn a_port_that_appears_later_is_unplaced() {
        let sides = resolve_sides(&firmware(&[("port0", Some("left"))]), &BTreeMap::new()).unwrap();
        let (port0, port2) = (port("port0"), port("port2"));
        assert_eq!(sides.unplaced([&port0]), None);
        assert_eq!(sides.unplaced([&port0, &port2]), Some(&port2));
        assert_eq!(sides.side(&port2), None);
    }

    #[test]
    fn center_without_override_is_an_error_naming_the_fix() {
        let err =
            resolve_sides(&firmware(&[("port0", Some("center"))]), &BTreeMap::new()).unwrap_err();
        assert_eq!(
            err.to_string(),
            "port0: firmware gives horizontal_position \"center\"; pass --side port0=left \
             or --side port0=right, or set port0 under [sides] in the config file \
             (Home Manager: services.cablegram.sides.port0)"
        );
    }

    #[test]
    fn override_covers_a_port_without_firmware_data() {
        let overrides = BTreeMap::from([(port("port0"), Side::Left)]);
        let sides = resolve_sides(&firmware(&[("port0", None)]), &overrides).unwrap();
        assert_eq!(sides.side(&port("port0")), Some(Side::Left));
    }

    #[test]
    fn override_for_a_missing_port_is_an_error() {
        let overrides = BTreeMap::from([(port("port9"), Side::Left)]);
        let err = resolve_sides(&firmware(&[("port0", Some("left"))]), &overrides).unwrap_err();
        assert_eq!(err, SideError::NoSuchPort(port("port9")));
    }
}
