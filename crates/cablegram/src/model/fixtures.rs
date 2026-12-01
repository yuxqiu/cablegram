//! Readings and devices for the model's tests. Identifiers are made up.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use cablegram_report::PortPower;
use ucsi::{PdContract, Pdo, PowerRole, SourcePdos};

use crate::model::observation::{
    Attachment, Device, DeviceId, DeviceKind, Medium, Observation, Port, PortName, Report,
    UsbCapability, UsbClass,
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
/// "2-3" is on (docs/usb-topology.md). No device has a kernel link.
pub fn reading(plugged: &[&str], devices: &[(&str, DeviceKind)]) -> Observation {
    let mut obs = Observation {
        reports: Some(BTreeMap::new()),
        ..Observation::default()
    };
    for name in ["port0", "port1"] {
        let p = Port {
            plugged: plugged.contains(&name),
        };
        obs.ports.insert(port(name), p);
    }
    for (id, kind) in devices {
        let attachment = match id.split_once('.') {
            Some((root, _)) => Attachment::BehindHub {
                root: usb(root),
                built_in: false,
            },
            None => Attachment::AtRoot { linked_port: None },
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

/// `obs` with the kernel linking the root device `bus_port` to `port_name`.
pub fn linked(mut obs: Observation, bus_port: &str, port_name: &str) -> Observation {
    obs.devices
        .get_mut(&usb(bus_port))
        .expect("the device to link")
        .attachment = Attachment::AtRoot {
        linked_port: Some(port(port_name)),
    };
    obs
}

/// Sets a port's report to a 20 V contract at `current_ma`.
pub fn with_power(
    mut obs: Observation,
    name: &str,
    current_ma: u32,
    written_at: Instant,
) -> Observation {
    let fixed = |voltage_mv, max_current_ma| Pdo::Fixed {
        voltage_mv,
        max_current_ma,
    };
    let pdos = SourcePdos::new(vec![fixed(5_000, 3_000), fixed(20_000, 4_500)]).unwrap();
    // pd.h: object position 2 at bit 28, the current in 10 mA units at
    // bits 10 and 0.
    let rdo = (2 << 28) | ((current_ma / 10) << 10) | (current_ma / 10);
    let power = PortPower::Contract {
        role: PowerRole::Sink,
        contract: PdContract::new(rdo, pdos).unwrap(),
    };
    obs.reports
        .get_or_insert_default()
        .insert(port(name), Report { power, written_at });
    obs
}

/// A USB 3 drive with a medium on a root-hub port, such as a stick.
pub const DRIVE: (&str, DeviceKind) = (
    "2-1",
    DeviceKind::Usb {
        class: UsbClass::Storage(Medium::Inserted),
        capability: UsbCapability::SuperSpeed,
        link_kbps: 10_000_000,
    },
);
/// A USB 3 hub on a root-hub port, such as a monitor's or a dock's.
pub const HUB: (&str, DeviceKind) = (
    "2-3",
    DeviceKind::Usb {
        class: UsbClass::Hub,
        capability: UsbCapability::SuperSpeed,
        link_kbps: 5_000_000,
    },
);
/// A USB 2 stick with a medium, behind `HUB`.
pub const STICK: (&str, DeviceKind) = (
    "2-3.1",
    DeviceKind::Usb {
        class: UsbClass::Storage(Medium::Inserted),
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
        class: UsbClass::Other,
        capability: UsbCapability::Usb2,
        link_kbps: 12_000,
    },
);

/// A USB 2 card reader on a root-hub port, with or without a medium.
pub fn reader(medium: Medium) -> (&'static str, DeviceKind) {
    (
        "2-1",
        DeviceKind::Usb {
            class: UsbClass::Storage(medium),
            capability: UsbCapability::Usb2,
            link_kbps: 480_000,
        },
    )
}
