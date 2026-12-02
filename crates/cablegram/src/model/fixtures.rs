//! Readings and devices for the model's tests. Identifiers are made up.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use cablegram_report::PortPower;
use ucsi::{PdContract, Pdo, PowerRole, SourcePdos};

use crate::model::observation::{
    Attachment, Device, DeviceId, DeviceKind, Medium, Observation, PortName, Receptacle, Report,
    RootPort, SocketFacts, TypeCPort, UsbAccess, UsbCapability, UsbClass, UsbSocket,
};

pub fn port(name: &str) -> PortName {
    PortName(name.into())
}

pub fn usb(bus_port: &str) -> DeviceId {
    DeviceId::Usb {
        bus_port: bus_port.into(),
    }
}

pub fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// A reading of two ports, those in `plugged` plugged, and `devices` present,
/// by bus and port path: "2-3.1" is behind a hub on the root-hub port that
/// "2-3" is on (docs/usb-topology.md). A root device hangs from its own
/// socket, "usb2-port3" for "2-3", which the reading lists. No device has a
/// kernel link, and no port or socket a firmware side.
pub fn reading(plugged: &[&str], devices: &[(&str, DeviceKind)]) -> Observation {
    let mut obs = Observation {
        reports: Some(BTreeMap::new()),
        ..Observation::default()
    };
    for name in ["port0", "port1"] {
        let p = TypeCPort {
            plugged: plugged.contains(&name),
            firmware_side: None,
        };
        obs.typec_ports.insert(port(name), p);
    }
    for (id, kind) in devices {
        let attachment = match id.split_once('.') {
            Some((root, _)) => Attachment::BehindHub {
                root: usb(root),
                built_in: false,
            },
            None => {
                let facts = SocketFacts {
                    peer: None,
                    firmware_side: None,
                };
                obs.sockets.insert(socket_of(id), facts);
                Attachment::Root(RootPort::RootHub {
                    linked_port: None,
                    socket: socket_of(id),
                })
            }
        };
        let device = Device {
            name: id.to_string(),
            kind: *kind,
            attachment,
        };
        obs.devices.insert(usb(id), device);
    }
    obs
}

/// `obs` with the kernel linking the root device `bus_port`'s root-hub
/// port to `port_name`. The socket stays in the reading, as the reader
/// keeps it; the inventory gives the device to the Type-C port.
pub fn linked(mut obs: Observation, bus_port: &str, port_name: &str) -> Observation {
    obs.devices
        .get_mut(&usb(bus_port))
        .expect("the device to link")
        .attachment = Attachment::Root(RootPort::RootHub {
        linked_port: Some(port(port_name)),
        socket: socket_of(bus_port),
    });
    obs
}

/// The socket of the root device `bus_port`: "usb2-port3" for "2-3".
pub fn socket_of(bus_port: &str) -> UsbSocket {
    let (bus, port) = bus_port
        .split_once('-')
        .expect("a root device's bus and port");
    UsbSocket(format!("usb{bus}-port{port}"))
}

/// The receptacle of the USB socket of the root device `bus_port`.
pub fn socket(bus_port: &str) -> Receptacle {
    Receptacle::Usb(socket_of(bus_port))
}

/// The receptacle of the Type-C port `name`.
pub fn typec(name: &str) -> Receptacle {
    Receptacle::TypeC(port(name))
}

/// Sets a port's report to a 20 V contract at `current_ma`, charging this
/// machine.
pub fn with_power(
    obs: Observation,
    name: &str,
    current_ma: u32,
    written_at: Instant,
) -> Observation {
    let power = pd_contract(PowerRole::Sink, 20_000, current_ma);
    with_report(obs, name, power, written_at)
}

/// Sets a port's report to `power`, written at `written_at`.
pub fn with_report(
    mut obs: Observation,
    name: &str,
    power: PortPower,
    written_at: Instant,
) -> Observation {
    obs.reports
        .get_or_insert_default()
        .insert(port(name), Report { power, written_at });
    obs
}

/// A USB-PD contract at `voltage_mv` (5 V or 20 V) and `current_ma`, from a
/// source offering 5 V at 3 A and 20 V at 4.5 A.
pub fn pd_contract(role: PowerRole, voltage_mv: u32, current_ma: u32) -> PortPower {
    let fixed = |voltage_mv, max_current_ma| Pdo::Fixed {
        voltage_mv,
        max_current_ma,
    };
    let pdos = SourcePdos::new(vec![fixed(5_000, 3_000), fixed(20_000, 4_500)]).unwrap();
    let position = if voltage_mv == 5_000 { 1 } else { 2 };
    // pd.h: object position at bit 28, the current in 10 mA units at bits
    // 10 and 0.
    let rdo = (position << 28) | ((current_ma / 10) << 10) | (current_ma / 10);
    PortPower::Contract {
        role,
        contract: PdContract::new(rdo, pdos).unwrap(),
    }
}

/// A USB 3 drive with a medium on a root-hub port, such as a stick.
pub const DRIVE: (&str, DeviceKind) = (
    "2-1",
    DeviceKind::Usb {
        access: UsbAccess::Authorized(UsbClass::Storage(Medium::Inserted)),
        capability: UsbCapability::SuperSpeed,
        link_kbps: 10_000_000,
    },
);
/// A USB 3 hub on a root-hub port, such as a monitor's or a dock's.
pub const HUB: (&str, DeviceKind) = (
    "2-3",
    DeviceKind::Usb {
        access: UsbAccess::Authorized(UsbClass::Hub),
        capability: UsbCapability::SuperSpeed,
        link_kbps: 5_000_000,
    },
);
/// A USB 2 stick with a medium, behind `HUB`.
pub const STICK: (&str, DeviceKind) = (
    "2-3.1",
    DeviceKind::Usb {
        access: UsbAccess::Authorized(UsbClass::Storage(Medium::Inserted)),
        capability: UsbCapability::Usb2,
        link_kbps: 480_000,
    },
);
/// A second stick behind `HUB`.
pub const STICK_2: (&str, DeviceKind) = ("2-3.2", STICK.1);
/// A keyboard behind `HUB`.
pub const KEYBOARD: (&str, DeviceKind) = (
    "2-3.3",
    DeviceKind::Usb {
        access: UsbAccess::Authorized(UsbClass::Other),
        capability: UsbCapability::Usb2,
        link_kbps: 12_000,
    },
);

/// A USB 2 card reader on a root-hub port, with or without a medium.
pub fn reader(medium: Medium) -> (&'static str, DeviceKind) {
    (
        "2-1",
        DeviceKind::Usb {
            access: UsbAccess::Authorized(UsbClass::Storage(medium)),
            capability: UsbCapability::Usb2,
            link_kbps: 480_000,
        },
    )
}
