//! The USB sockets of the root hubs: every root-hub port read once, and
//! the two halves of a pair the kernel joins as `peer`s put into one socket.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::attr;
use super::read::{attribute, firmware_side, hub_ports, link_target, linked_port, listing};
use crate::input::{Disagreement, ReadError, warn_unless_gone};
use crate::model::observation::{PortName, ReceptacleName, SocketFacts, UsbSocket};
use crate::model::placement::Side;
use cablegram_report::kernel_text;

/// The USB sockets of every root hub, each read once, and the socket of
/// each readable root-hub port.
pub(super) struct RootHubSockets {
    pub(super) sockets: Vec<SocketRead>,
    /// Each root-hub port's socket in `sockets`, by the port's canonical
    /// directory.
    by_port: BTreeMap<PathBuf, usize>,
}

impl RootHubSockets {
    /// Reads every port of the root hubs in `usb_devices`
    /// (`/sys/bus/usb/devices`, where root hubs are `usbN`), then puts the
    /// two halves of a pair the kernel joins as `peer`s into one socket. A
    /// port that can't be read, or a pair whose halves disagree, is logged
    /// and has no socket.
    pub(super) fn read(usb_devices: &Path) -> Self {
        let devices = listing(usb_devices).inspect_err(|e| warn_unless_gone(usb_devices, e));
        let root_hubs = devices
            .unwrap_or_default()
            .into_iter()
            .filter(|d| kernel_text::numbered(&d.name, "usb").is_some());
        let mut ports = BTreeMap::new();
        for hub in root_hubs {
            let bus_kbps = attribute(&hub.path.join("speed"), attr::usb_speed_kbps);
            let Ok(bus_kbps) = bus_kbps.inspect_err(|e| warn_unless_gone(&hub.path, e)) else {
                continue;
            };
            let hub_ports = hub_ports(&hub).inspect_err(|e| warn_unless_gone(&hub.path, e));
            for port in hub_ports.unwrap_or_default() {
                let read = fs::canonicalize(&port.path)
                    .map_err(|e| ReadError::io(&port.path, e))
                    .and_then(|dir| Ok((PortRead::read(&dir, &port.name, bus_kbps)?, dir)));
                if let Ok((read, dir)) = read.inspect_err(|e| warn_unless_gone(&port.path, e)) {
                    ports.insert(dir, read);
                }
            }
        }
        let (sockets, disagreements) = RootHubSockets::from_ports(&ports);
        for (socket, on) in disagreements {
            let error = ReadError::HalvesDisagree {
                socket: socket.clone(),
                on,
            };
            warn_unless_gone(&socket, &error);
        }
        sockets
    }

    /// Puts the two halves of a pair of `ports` the kernel joins as
    /// `peer`s into one socket; a pair whose halves disagree has none, and
    /// is returned beside the sockets, as its naming half's directory and
    /// what they disagree on.
    ///
    /// A port whose peer couldn't be read has no socket. A socket the
    /// firmware marks built in is left out: nothing in it was plugged in by
    /// the user.
    fn from_ports(ports: &BTreeMap<PathBuf, PortRead>) -> (Self, Vec<(PathBuf, Disagreement)>) {
        // Each port's socket is named by the half on the slower bus.
        let mut halves: BTreeMap<&PathBuf, Vec<&PathBuf>> = BTreeMap::new();
        for (dir, port) in ports {
            let naming = match &port.peer {
                None => dir,
                Some(peer) => match ports.get_key_value(peer) {
                    Some((peer, other)) if other.bus_kbps < port.bus_kbps => peer,
                    Some(_) => dir,
                    // Its peer couldn't be read, which is reported with
                    // the peer, unless it is gone.
                    None => continue,
                },
            };
            halves.entry(naming).or_default().push(dir);
        }
        let mut sockets = Vec::new();
        let mut by_port = BTreeMap::new();
        let mut disagreements = Vec::new();
        for (naming, members) in halves {
            match SocketRead::join(naming, &members, ports) {
                Ok(Some(socket)) => {
                    for member in members {
                        by_port.insert(member.clone(), sockets.len());
                    }
                    sockets.push(socket);
                }
                Ok(None) => {}
                Err(on) => disagreements.push((naming.clone(), on)),
            }
        }
        (RootHubSockets { sockets, by_port }, disagreements)
    }

    /// Each root-hub port that was read, by its canonical directory, with
    /// its socket.
    pub(super) fn ports(&self) -> impl Iterator<Item = (&Path, &SocketRead)> {
        self.by_port
            .iter()
            .map(|(dir, &i)| (dir.as_path(), &self.sockets[i]))
    }
}

/// A root-hub port's own attributes, read from its directory
/// `usbN/N-0:1.0/usbN-portM`.
struct PortRead {
    name: String,
    /// The firmware marks it built in (`connect_type`).
    built_in: bool,
    /// The Type-C port its `connector` link names.
    linked_port: Option<PortName>,
    /// The root-hub port the kernel pairs it with on the other bus of its
    /// controller: one physical USB 3 socket (`find_and_link_peer`,
    /// drivers/usb/core/port.c).
    peer: Option<PathBuf>,
    /// The speed of its bus: its root hub's `speed` (480 Mb/s for USB 2).
    bus_kbps: u32,
    /// Read for each half, so a side that can't be read is logged for the
    /// port at fault; a socket takes its naming half's.
    firmware_side: Option<Side>,
}

impl PortRead {
    /// The port `name` at `dir`, on a bus of `bus_kbps`.
    fn read(dir: &Path, name: &str, bus_kbps: u32) -> Result<Self, ReadError> {
        let connect_type = attribute(&dir.join("connect_type"), attr::connect_type)?;
        Ok(PortRead {
            name: name.to_string(),
            built_in: connect_type.is_built_in(),
            linked_port: linked_port(&dir.join("connector"))?,
            peer: link_target(&dir.join("peer"))?,
            bus_kbps,
            firmware_side: firmware_side(dir),
        })
    }
}

/// A USB socket: one root-hub port, or the two halves of a pair, read
/// together.
pub(super) struct SocketRead {
    /// Named by the half on the slower bus, the USB 2 one.
    pub(super) socket: UsbSocket,
    /// The Type-C port the kernel links it to: either half's `connector`
    /// link; two that differ are a problem.
    pub(super) linked_port: Option<PortName>,
    /// Its other name, and its side from the firmware (the naming half's).
    pub(super) facts: SocketFacts,
}

impl SocketRead {
    /// The socket named by the port at `naming`, of the ports at
    /// `members`, which include it; `None` for one the firmware marks built
    /// in, which both halves must agree on.
    fn join(
        naming: &Path,
        members: &[&PathBuf],
        ports: &BTreeMap<PathBuf, PortRead>,
    ) -> Result<Option<Self>, Disagreement> {
        let own = &ports[naming];
        let halves: Vec<&PortRead> = members.iter().map(|dir| &ports[*dir]).collect();
        if halves.iter().any(|half| half.built_in != own.built_in) {
            return Err(Disagreement::BuiltIn);
        }
        let mut links = halves.iter().filter_map(|half| half.linked_port.as_ref());
        let linked_port = links.next().cloned();
        if links.any(|other| Some(other) != linked_port.as_ref()) {
            return Err(Disagreement::LinkedPort);
        }
        if own.built_in {
            return Ok(None);
        }
        let peer = halves
            .iter()
            .find(|half| half.name != own.name)
            .map(|half| ReceptacleName(half.name.clone()));
        Ok(Some(SocketRead {
            socket: UsbSocket(own.name.clone()),
            linked_port,
            facts: SocketFacts {
                peer,
                firmware_side: own.firmware_side,
            },
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hotplug port named `name` on a bus of `bus_kbps`, paired with
    /// `peer` if given.
    fn port(name: &str, bus_kbps: u32, peer: Option<&str>) -> (PathBuf, PortRead) {
        let read = PortRead {
            name: name.into(),
            built_in: false,
            linked_port: None,
            peer: peer.map(PathBuf::from),
            bus_kbps,
            firmware_side: None,
        };
        (PathBuf::from(name), read)
    }

    /// The USB 2 half `usb3-port6` and the USB 3 half `usb4-port1`.
    fn pair() -> BTreeMap<PathBuf, PortRead> {
        BTreeMap::from([
            port("usb3-port6", 480_000, Some("usb4-port1")),
            port("usb4-port1", 20_000_000, Some("usb3-port6")),
        ])
    }

    /// The sockets made of `ports`, by name, and each disagreement: the
    /// port it is about, and what the halves disagree on.
    fn sockets(ports: &BTreeMap<PathBuf, PortRead>) -> (Vec<String>, Vec<(PathBuf, Disagreement)>) {
        let (read, disagreements) = RootHubSockets::from_ports(ports);
        let names = read.sockets.iter().map(|s| s.socket.0.clone()).collect();
        (names, disagreements)
    }

    #[test]
    fn a_pair_is_one_socket_named_by_its_usb_2_half() {
        let ports = pair();
        let (read, problems) = RootHubSockets::from_ports(&ports);
        let names: Vec<&str> = read.sockets.iter().map(|s| s.socket.0.as_str()).collect();
        assert_eq!((names, problems), (vec!["usb3-port6"], vec![]));
        let (_, usb3_half) = read
            .ports()
            .find(|(dir, _)| *dir == Path::new("usb4-port1"))
            .unwrap();
        let facts = &usb3_half.facts;
        assert_eq!(facts.peer, Some(ReceptacleName("usb4-port1".into())));
    }

    #[test]
    fn halves_that_disagree_on_being_built_in_are_a_problem() {
        let mut ports = pair();
        ports.get_mut(Path::new("usb4-port1")).unwrap().built_in = true;
        let (names, problems) = sockets(&ports);
        assert!(names.is_empty());
        assert_eq!(
            problems,
            [(PathBuf::from("usb3-port6"), Disagreement::BuiltIn)]
        );
    }

    #[test]
    fn halves_linked_to_different_type_c_ports_are_a_problem() {
        let mut ports = pair();
        ports.get_mut(Path::new("usb3-port6")).unwrap().linked_port =
            Some(PortName("port0".into()));
        ports.get_mut(Path::new("usb4-port1")).unwrap().linked_port =
            Some(PortName("port1".into()));
        let (names, problems) = sockets(&ports);
        assert!(names.is_empty());
        assert_eq!(
            problems,
            [(PathBuf::from("usb3-port6"), Disagreement::LinkedPort)]
        );
    }

    #[test]
    fn a_port_whose_peer_could_not_be_read_has_no_socket() {
        // The peer's own read failure is the problem reported.
        let ports = BTreeMap::from([port("usb4-port1", 20_000_000, Some("usb3-port6"))]);
        let (names, problems) = sockets(&ports);
        assert!(names.is_empty());
        assert!(problems.is_empty(), "{problems:?}");
    }
}
