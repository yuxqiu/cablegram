//! The I/O layer against a hand-built sysfs tree and report directory
//! (`common::Machine`): what one reading finds, and what it logs.

mod common;

use std::fs;

use cablegram::model::observation::{
    Attachment, DeviceId, DeviceKind, Medium, PortName, ReceptacleName, RootPort, SocketFacts,
    Usb4Link, Usb4Protocol, UsbAccess, UsbCapability, UsbClass, UsbSocket,
};
use cablegram::model::placement::Side;

use common::*;

#[test]
fn reads_ports_devices_and_power() {
    let m = Machine::new();
    plug_in_usb4_display(&m);
    m.usb_device("3-1", "Pocket SSD", "00", "08", "5000", true);
    let obs = m.source().observe();

    assert!(obs.typec_ports[&PortName("port1".into())].plugged);
    assert!(!obs.typec_ports[&PortName("port0".into())].plugged);
    let reports = obs.reports.as_ref().unwrap();
    assert!(reports.contains_key(&PortName("port1".into())));
    assert!(!reports.contains_key(&PortName("port0".into())));

    let device = |id: &DeviceId| obs.devices[id].clone();
    let display = device(&usb4("0-1"));
    let lanes = Usb4Link {
        protocol: None,
        lanes: 2,
        lane_kbps: 20_000_000,
    };
    assert_eq!(display.kind, DeviceKind::Usb4(lanes));
    assert_eq!(display.name, "Display 27");
    assert_eq!(display.link_kbps(), 40_000_000);
    let usb3 = UsbCapability::SuperSpeed;
    assert_eq!(
        device(&usb("2-3")).kind,
        DeviceKind::Usb {
            access: UsbAccess::Authorized(UsbClass::Hub),
            capability: usb3,
            link_kbps: 10_000_000
        }
    );
    assert_eq!(
        device(&usb("2-3.2")).kind,
        DeviceKind::Usb {
            access: UsbAccess::Authorized(UsbClass::Other),
            capability: usb3,
            link_kbps: 5_000_000
        }
    );
    // The hub is on a root-hub port, its own socket; the LAN adapter behind
    // it names it. The display is a USB4 router on a USB4 port.
    assert_eq!(
        device(&usb("2-3")).attachment,
        Attachment::Root(RootPort::RootHub {
            linked_port: None,
            socket: UsbSocket("usb2-port3".into())
        })
    );
    assert_eq!(
        display.attachment,
        Attachment::Root(RootPort::Usb4 { linked_port: None })
    );
    assert_eq!(
        device(&usb("2-3.2")).attachment,
        Attachment::BehindHub {
            root: usb("2-3"),
            built_in: false
        }
    );
    assert_eq!(
        device(&usb("3-1")).kind,
        DeviceKind::Usb {
            access: UsbAccess::Authorized(UsbClass::Storage(Medium::Empty)),
            capability: usb3,
            link_kbps: 5_000_000
        }
    );
    // Root hubs and the host router are not devices.
    assert!(!obs.devices.contains_key(&usb("usb2")));
    assert!(!obs.devices.contains_key(&usb4("0-0")));
}

#[test]
fn missing_report_dir_means_helper_not_running() {
    let m = Machine::new();
    fs::remove_dir_all(m.reports.path()).unwrap();
    let obs = m.source().observe();
    assert_eq!(obs.reports, None);
}

#[test]
fn unreadable_report_is_missing() {
    let m = Machine::new();
    m.report("port1.json", "{ not json");
    let obs = m.source().observe();
    assert!(obs.reports.unwrap().is_empty());
}

#[test]
fn report_belongs_to_the_port_in_its_file_name() {
    let m = Machine::new();
    m.report("port0.json", CHARGING_90W);
    m.report("port0.json.1234.tmp", CHARGING_90W);
    let obs = m.source().observe();
    let reports = obs.reports.unwrap();
    assert_eq!(
        reports.keys().collect::<Vec<_>>(),
        vec![&PortName("port0".into())]
    );
}

#[test]
fn low_speed_device_keeps_its_fraction() {
    let m = Machine::new();
    m.usb_device("3-3", "Keyboard", "00", "03", "1.5", false);
    let obs = m.source().observe();
    assert_eq!(obs.devices[&usb("3-3")].link_kbps(), 1_500);
}

#[test]
fn superspeed_capability_comes_from_the_bos_whatever_the_link() {
    let m = Machine::new();
    // A USB 3 drive held to 480 Mb/s still lists SuperSpeed in its BOS.
    m.usb_device("3-1", "Pocket SSD", "00", "08", "480", true);
    // A USB 2.1 device has a BOS too, without a SuperSpeed capability.
    m.usb_device("3-2", "Camera", "ef", "0e", "480", false);
    let obs = m.source().observe();
    let kind = |id| obs.devices[&usb(id)].kind;
    assert_eq!(
        kind("3-1"),
        DeviceKind::Usb {
            access: UsbAccess::Authorized(UsbClass::Storage(Medium::Empty)),
            capability: UsbCapability::SuperSpeed,
            link_kbps: 480_000
        }
    );
    assert_eq!(
        kind("3-2"),
        DeviceKind::Usb {
            access: UsbAccess::Authorized(UsbClass::Other),
            capability: UsbCapability::Usb2,
            link_kbps: 480_000
        }
    );
}

#[test]
fn a_drive_holds_a_medium_when_its_disk_has_sectors() {
    let m = Machine::new();
    m.usb_device("3-1", "Backup Stick", "00", "08", "480", false);
    m.disk("3-1", "31277232");
    m.usb_device("3-2", "SD Reader", "00", "08", "480", false);
    m.disk("3-2", "0");
    let obs = m.source().observe();
    let class = |id| match obs.devices[&usb(id)].kind {
        DeviceKind::Usb {
            access: UsbAccess::Authorized(class),
            ..
        } => class,
        DeviceKind::Usb { .. } => panic!("{id} is blocked"),
        DeviceKind::Usb4(_) => panic!("{id} is not USB"),
    };
    assert_eq!(class("3-1"), UsbClass::Storage(Medium::Inserted));
    assert_eq!(class("3-2"), UsbClass::Storage(Medium::Empty));
    assert_eq!(m.sysfs_warnings(), Vec::<String>::new());
}

#[test]
fn cable_without_partner_is_not_a_plug() {
    let m = Machine::new();
    write(&m.typec().join("port0-cable"), &[("type", "passive")]);
    assert!(!m.source().observe().typec_ports[&PortName("port0".into())].plugged);
}

#[test]
fn every_observed_port_has_its_firmware_side() {
    let m = Machine::new();
    write(
        &m.typec().join("port1/physical_location"),
        &[("horizontal_position", "left")],
    );
    let ports = m.source().observe().typec_ports;
    let side = |name: &str| ports[&PortName(name.into())].firmware_side;
    assert_eq!(side("port0"), None);
    assert_eq!(side("port1"), Some(Side::Left));
}

/// A USB 3 socket is two root-hub ports the kernel pairs as peers: its
/// USB 2 port (bus 3, 480 Mb/s here) names it, and the user may name
/// either. Built-in ports are no sockets.
#[test]
fn a_usb_3_socket_is_named_by_its_usb_2_port() {
    let m = Machine::new();
    write(&m.usb().join("usb3"), &[("speed", "480")]);
    m.root_port("3-6", "hotplug", None);
    m.root_port("2-1", "hotplug", None);
    m.peer("2-1", "3-6");
    write(
        &m.root_port_dir("3-6").join("physical_location"),
        &[("horizontal_position", "right")],
    );
    m.root_port("3-5", "hardwired", None);
    m.root_port("3-2", "hotplug", Some("port0"));
    m.usb_device("2-1", "Fast Stick", "00", "08", "5000", true);

    let obs = m.source().observe();
    let socket = UsbSocket("usb3-port6".into());
    assert_eq!(
        obs.devices[&usb("2-1")].attachment,
        Attachment::Root(RootPort::RootHub {
            linked_port: None,
            socket: socket.clone()
        })
    );
    let sockets: Vec<_> = obs.sockets.into_iter().collect();
    assert_eq!(
        sockets,
        [
            (
                UsbSocket("usb3-port2".into()),
                SocketFacts {
                    peer: None,
                    firmware_side: None,
                }
            ),
            (
                socket,
                SocketFacts {
                    peer: Some(ReceptacleName("usb2-port1".into())),
                    firmware_side: Some(Side::Right),
                }
            )
        ]
    );
}

/// A socket whose firmware side can't be read keeps its devices; it only
/// has no firmware side, as a Type-C port would.
#[test]
fn a_socket_whose_side_cannot_be_read_keeps_its_device() {
    use std::os::unix::fs::PermissionsExt;
    let m = Machine::new();
    m.usb_device("3-2", "Backup Stick", "00", "08", "480", false);
    let file = m
        .root_port_dir("3-2")
        .join("physical_location/horizontal_position");
    write(file.parent().unwrap(), &[("horizontal_position", "left")]);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
    let obs = m.source().observe();
    assert!(obs.devices.contains_key(&usb("3-2")));
    let socket = &obs.sockets[&UsbSocket("usb3-port2".into())];
    assert_eq!(socket.firmware_side, None);
}

/// A kernel link on either half of a USB 3 pair links the whole socket: a
/// device on the other half carries the same Type-C port, which the
/// inventory then puts it on.
#[test]
fn a_link_on_one_half_of_a_pair_links_both() {
    let m = Machine::new();
    write(&m.usb().join("usb3"), &[("speed", "480")]);
    m.root_port("3-2", "hotplug", Some("port1"));
    m.root_port("2-4", "hotplug", None);
    m.peer("2-4", "3-2");
    m.usb_device("2-4", "Fast Stick", "00", "08", "5000", true);
    let obs = m.source().observe();
    assert_eq!(
        obs.devices[&usb("2-4")].attachment,
        Attachment::Root(RootPort::RootHub {
            linked_port: Some(PortName("port1".into())),
            socket: UsbSocket("usb3-port2".into())
        })
    );
}

/// The kernel links a new device to its root-hub port only after its
/// drivers have probed (`usb_new_device`, drivers/usb/core/hub.c): a reading
/// in between sees no link yet.
#[test]
fn a_device_not_yet_linked_to_its_port_waits_for_a_later_reading() {
    let m = Machine::new();
    m.usb_device("3-1", "Headset", "00", "01", "480", false);
    fs::remove_file(m.usb().join("3-1/port")).unwrap();
    fs::remove_file(m.root_port_dir("3-1").join("device")).unwrap();
    assert_eq!(m.sysfs_warnings(), Vec::<String>::new());
    assert!(m.source().observe().devices.is_empty());
}

/// A device behind a hub is linked to the hub's port last, as on a root hub:
/// before that it may not have its interfaces yet, so a drive would read as
/// something else.
#[test]
fn a_device_behind_a_hub_not_yet_linked_waits_for_a_later_reading() {
    let m = Machine::new();
    m.usb_device("2-3", "Travel Hub", "09", "09", "5000", true);
    m.usb_device("2-3.1", "Backup Stick", "00", "08", "480", true);
    fs::remove_file(m.usb().join("2-3.1/port")).unwrap();
    fs::remove_file(m.usb().join("2-3/2-3:1.0/2-3-port1/device")).unwrap();
    fs::remove_dir_all(m.usb().join("2-3.1/2-3.1:1.0")).unwrap();
    assert_eq!(m.sysfs_warnings(), Vec::<String>::new());
    let obs = m.source().observe();
    assert!(obs.devices.contains_key(&usb("2-3")));
    assert!(!obs.devices.contains_key(&usb("2-3.1")));
}

/// A device the kernel hasn't authorized has no configuration, so no
/// interfaces (`usb_generic_driver_probe`, drivers/usb/core/generic.c): it
/// reads as blocked, not as what its descriptor claims.
#[test]
fn a_device_the_kernel_has_not_authorized_reads_as_blocked() {
    let m = Machine::new();
    m.usb_device("3-2", "USB2.1 Hub", "09", "09", "480", true);
    write(&m.usb().join("3-2"), &[("authorized", "0")]);
    fs::remove_dir_all(m.usb().join("3-2/3-2:1.0")).unwrap();
    assert_eq!(m.sysfs_warnings(), Vec::<String>::new());
    let obs = m.source().observe();
    assert_eq!(
        obs.devices[&usb("3-2")].kind,
        DeviceKind::Usb {
            access: UsbAccess::Blocked { hub: true },
            capability: UsbCapability::SuperSpeed,
            link_kbps: 480_000,
        }
    );
}

/// The kernel adds an interface's directory before its attributes
/// (`device_add`): a reading in between sees no `bInterfaceClass` yet, and
/// the interface isn't a drive's yet. That is no problem.
#[test]
fn an_interface_without_its_class_yet_is_not_a_drive_yet() {
    let m = Machine::new();
    m.usb_device("3-1", "Backup Stick", "00", "08", "480", false);
    fs::remove_file(m.usb().join("3-1/3-1:1.0/bInterfaceClass")).unwrap();
    assert_eq!(m.sysfs_warnings(), Vec::<String>::new());
    let kind = m.source().observe().devices[&usb("3-1")].kind;
    assert!(
        matches!(
            kind,
            DeviceKind::Usb {
                access: UsbAccess::Authorized(UsbClass::Other),
                ..
            }
        ),
        "{kind:?}"
    );
}

/// A value a card depends on that can't be read is a problem with the
/// read's own error, and its device is left out rather than read as a
/// default: no "removable" as "", no class as 0, no capability as USB 2.
#[test]
fn a_device_whose_card_values_cannot_be_read_is_a_problem() {
    // A drive's class comes from its interface; a hub's from its device.
    for (device, file, error) in [
        ("2-3.1", "removable", "Is a directory"),
        ("2-3.1", "2-3.1:1.0/bInterfaceClass", "Is a directory"),
        ("2-3.2", "bDeviceClass", "Is a directory"),
        (
            "2-3.1",
            "bos_descriptors",
            "isn't a value the kernel prints",
        ),
    ] {
        let m = Machine::new();
        m.usb_device("2-3", "Travel Hub", "09", "09", "5000", true);
        m.usb_device("2-3.1", "Backup Stick", "00", "08", "480", true);
        m.usb_device("2-3.2", "Inner Hub", "09", "09", "480", false);
        let path = m.usb().join(device).join(file);
        if file == "bos_descriptors" {
            fs::write(&path, b"not a BOS").unwrap();
        } else {
            fs::remove_file(&path).unwrap();
            fs::create_dir(&path).unwrap();
        }
        let warnings = m.sysfs_warnings();
        assert_eq!(warnings.len(), 1, "{file}: {warnings:?}");
        assert!(warnings[0].contains(&format!("/{file}: ")), "{warnings:?}");
        assert!(warnings[0].contains(error), "{warnings:?}");
        assert!(!m.source().observe().devices.contains_key(&usb(device)));
    }
}

/// A root hub added at runtime appears before its interface directory
/// (`usb_set_configuration`) and its ports (`hub_probe`).
#[test]
fn a_root_hub_without_its_ports_yet_has_none() {
    let m = Machine::new();
    write(&m.usb().join("usb5"), &[("speed", "480")]);
    assert_eq!(m.sysfs_warnings(), Vec::<String>::new());
}

/// The kernel prints a router's name as its DROM holds it, unchecked: a
/// byte that isn't UTF-8 shows as U+FFFD and the router keeps its card.
#[test]
fn a_router_name_that_is_not_utf_8_still_names_it() {
    let m = Machine::new();
    plug_in_usb4_display(&m);
    let router = m.sysfs.path().join("bus/thunderbolt/devices/0-1");
    fs::write(router.join("device_name"), b"Display \xff\n").unwrap();
    assert_eq!(m.sysfs_warnings(), Vec::<String>::new());
    assert_eq!(
        m.source().observe().devices[&usb4("0-1")].name,
        "Display \u{fffd}"
    );
}

#[test]
fn router_without_link_attributes_is_skipped() {
    let m = Machine::new();
    m.usb4_router("0-0", &[]);
    m.usb4_router("0-1", &[("device_name", "Old Dock")]);
    assert!(m.source().observe().devices.is_empty());
    let warnings = m.sysfs_warnings();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("0-1/rx_speed: No such file"),
        "{warnings:?}"
    );
}

#[test]
fn a_device_its_hub_marks_fixed_is_built_in() {
    let m = Machine::new();
    m.usb_device("2-3", "Dock", "09", "09", "10000", true);
    m.usb_device("2-3.1", "2.5G LAN", "00", "ff", "5000", true);
    write(&m.usb().join("2-3.1"), &[("removable", "fixed")]);
    m.usb_device("2-3.2", "Backup Stick", "00", "08", "480", false);
    write(&m.usb().join("2-3.2"), &[("removable", "removable")]);
    let obs = m.source().observe();
    let built_in = |id| match &obs.devices[&usb(id)].attachment {
        Attachment::BehindHub { built_in, .. } => *built_in,
        Attachment::Root(_) => {
            panic!("{id} is behind the hub")
        }
    };
    assert!(built_in("2-3.1"));
    assert!(!built_in("2-3.2"));
}

#[test]
fn unnamed_usb_device_gets_its_ids() {
    let m = Machine::new();
    m.usb_device("3-2", "", "00", "03", "12", false);
    let obs = m.source().observe();
    assert_eq!(obs.devices[&usb("3-2")].name, "USB device 1234:5678");
}

#[test]
fn devices_on_built_in_ports_are_left_out() {
    let m = Machine::new();
    m.root_port("3-5", "hardwired", None);
    m.usb_device("3-5", "Integrated Camera", "ef", "0e", "480", false);
    m.root_port("3-2", "hotplug", None);
    m.usb_device("3-2", "Pocket SSD", "00", "08", "480", false);
    let obs = m.source().observe();
    assert!(!obs.devices.contains_key(&usb("3-5")));
    assert_eq!(
        obs.devices[&usb("3-2")].attachment,
        Attachment::Root(RootPort::RootHub {
            linked_port: None,
            socket: UsbSocket("usb3-port2".into())
        })
    );
}

#[test]
fn connector_link_names_the_port_of_the_root_device() {
    let m = Machine::new();
    m.root_port("2-3", "hotplug", Some("port1"));
    m.usb_device("2-3", "Display Hub", "09", "09", "10000", true);
    m.usb_device("2-3.2", "2.5G LAN", "00", "ff", "5000", true);
    let obs = m.source().observe();
    assert_eq!(
        obs.devices[&usb("2-3")].attachment,
        Attachment::Root(RootPort::RootHub {
            linked_port: Some(PortName("port1".into())),
            socket: UsbSocket("usb2-port3".into())
        })
    );
    assert_eq!(
        obs.devices[&usb("2-3.2")].attachment,
        Attachment::BehindHub {
            root: usb("2-3"),
            built_in: false
        }
    );
}

#[test]
fn usb4_router_takes_the_host_adapters_connector_and_protocol() {
    let m = Machine::new();
    let host_port = m
        .sysfs
        .path()
        .join("bus/thunderbolt/devices/0-0/usb4_port3");
    write(&host_port, &[("link", "usb4")]);
    std::os::unix::fs::symlink(m.typec().join("port0"), host_port.join("connector")).unwrap();
    m.usb4_router("0-0", &[]);
    m.usb4_router(
        "0-3",
        &[
            ("device_name", "Dock"),
            ("rx_speed", "20.0 Gb/s"),
            ("rx_lanes", "2"),
        ],
    );
    let obs = m.source().observe();
    let dock = &obs.devices[&usb4("0-3")];
    assert_eq!(
        dock.attachment,
        Attachment::Root(RootPort::Usb4 {
            linked_port: Some(PortName("port0".into()))
        })
    );
    let link = Usb4Link {
        protocol: Some(Usb4Protocol::Usb4),
        lanes: 2,
        lane_kbps: 20_000_000,
    };
    assert_eq!(dock.kind, DeviceKind::Usb4(link));
}
