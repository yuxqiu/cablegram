//! The I/O layer against a hand-built sysfs tree and report directory, and
//! the whole pure pipeline (source → tracker → card) on top of it.
//! Identifiers are made up.

use std::fs;
use std::path::{Path, PathBuf};

use std::time::{Instant, SystemTime};
use tempfile::TempDir;

use cablegram::input::Source;
use cablegram::model::card::Tone;
use cablegram::model::observation::{
    Attachment, DeviceId, DeviceKind, Medium, PortName, Usb4Link, Usb4Protocol, UsbCapability,
    UsbClass,
};
use cablegram::model::tracker::{CardAbout, Effect, SETTLE, Tracker};

fn usb(bus_port: &str) -> DeviceId {
    DeviceId::Usb {
        bus_port: bus_port.into(),
    }
}

fn usb4(route: &str) -> DeviceId {
    DeviceId::Usb4 {
        route: route.into(),
    }
}

/// A Binary Object Store (`bos_descriptors`, USB 3.2 §9.6.2): the BOS
/// header, then a USB 2.0 Extension capability, then, for a SuperSpeed
/// device, a SuperSpeed capability listing Full, High and Gen 1 speeds.
fn bos(superspeed: bool) -> Vec<u8> {
    let usb2_extension = [7, 0x10, 0x02, 0x02, 0x00, 0x00, 0x00];
    let superspeed_cap = [10, 0x10, 0x03, 0x00, 0x0e, 0x00, 0x01, 0x0a, 0xff, 0x07];
    let mut caps = usb2_extension.to_vec();
    if superspeed {
        caps.extend(superspeed_cap);
    }
    let total = (5 + caps.len()) as u16;
    let count = if superspeed { 2 } else { 1 };
    let mut blob = vec![5, 0x0f, total as u8, (total >> 8) as u8, count];
    blob.extend(caps);
    blob
}

fn write(dir: &Path, attrs: &[(&str, &str)]) {
    fs::create_dir_all(dir).unwrap();
    for (name, value) in attrs {
        fs::write(dir.join(name), format!("{value}\n")).unwrap();
    }
}

/// A fake machine: two Type-C ports and two USB root hubs.
struct Machine {
    sysfs: TempDir,
    reports: TempDir,
}

impl Machine {
    fn new() -> Self {
        let m = Machine {
            sysfs: tempfile::tempdir().unwrap(),
            reports: tempfile::tempdir().unwrap(),
        };
        for port in ["port0", "port1"] {
            write(
                &m.typec().join(port),
                &[("data_role", "[host]"), ("power_role", "[sink]")],
            );
        }
        for bus in ["usb2", "usb3"] {
            write(
                &m.usb().join(bus),
                &[
                    ("idVendor", "1d6b"),
                    ("idProduct", "0003"),
                    ("bDeviceClass", "09"),
                    ("speed", "10000"),
                ],
            );
        }
        m
    }

    fn typec(&self) -> PathBuf {
        self.sysfs.path().join("class/typec")
    }

    fn usb(&self) -> PathBuf {
        self.sysfs.path().join("bus/usb/devices")
    }

    fn plug(&self, port: &str) {
        write(
            &self.typec().join(format!("{port}-partner")),
            &[("type", "")],
        );
    }

    fn usb_device(
        &self,
        bus_port: &str,
        product: &str,
        class: &str,
        interface_class: &str,
        speed: &str,
        superspeed: bool,
    ) {
        let dir = self.usb().join(bus_port);
        write(
            &dir,
            &[
                ("idVendor", "1234"),
                ("idProduct", "5678"),
                ("bDeviceClass", class),
                ("product", product),
                ("speed", speed),
            ],
        );
        fs::write(dir.join("bos_descriptors"), bos(superspeed)).unwrap();
        write(
            &dir.join(format!("{bus_port}:1.0")),
            &[("bInterfaceClass", interface_class)],
        );
    }

    /// Gives the storage device `bus_port` a disk of `sectors` 512-byte
    /// sectors, where usb-storage puts it:
    /// `<interface>/host0/target0:0:0/0:0:0:0/block/sda/size`.
    fn disk(&self, bus_port: &str, sectors: &str) {
        let block = self.usb().join(bus_port).join(format!(
            "{bus_port}:1.0/host0/target0:0:0/0:0:0:0/block/sda"
        ));
        write(&block, &[("size", sectors)]);
    }

    /// Wires the root-hub device `bus_port` (e.g. `3-5`) to its root-hub
    /// port the way the kernel does: a `port` link in the device directory
    /// to the port directory, which has `connect_type` and, when the
    /// firmware's _PLD data matches, a `connector` link to a Type-C port.
    fn root_port(&self, bus_port: &str, connect_type: &str, connector: Option<&str>) {
        let (bus, port) = bus_port.split_once('-').unwrap();
        let port_dir = self
            .usb()
            .join(format!("usb{bus}/{bus}-0:1.0/usb{bus}-port{port}"));
        write(&port_dir, &[("connect_type", connect_type)]);
        if let Some(typec) = connector {
            std::os::unix::fs::symlink(self.typec().join(typec), port_dir.join("connector"))
                .unwrap();
        }
        let device_dir = self.usb().join(bus_port);
        fs::create_dir_all(&device_dir).unwrap();
        std::os::unix::fs::symlink(&port_dir, device_dir.join("port")).unwrap();
    }

    fn usb4_router(&self, route: &str, attrs: &[(&str, &str)]) {
        write(
            &self
                .sysfs
                .path()
                .join("bus/thunderbolt/devices")
                .join(route),
            attrs,
        );
    }

    /// Writes a report stamped with the exact current time. File systems
    /// stamp new files from a coarse clock (tmpfs: the last timer tick), which
    /// can fall before a reading taken a moment earlier; the helper's real
    /// writes come at least its 500 ms debounce after a plug.
    fn report(&self, file: &str, json: &str) {
        let path = self.reports.path().join(file);
        fs::write(&path, json).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now())
            .unwrap();
    }

    fn source(&self) -> Source {
        Source::new(self.sysfs.path(), self.reports.path())
    }
}

const CHARGING_90W: &str = r#"{"state":"contract","role":"sink",
  "contract":{"rdo":537332162,"source_pdos":[{"type":"fixed","voltage_mv":5000,"max_current_ma":3000},{"type":"fixed","voltage_mv":20000,"max_current_ma":4500}]}}"#;

fn plug_in_usb4_display(m: &Machine) {
    m.plug("port1");
    m.usb4_router("0-0", &[("generation", "4")]);
    m.usb4_router(
        "0-1",
        &[
            ("generation", "4"),
            ("device_name", "Display 27"),
            ("vendor_name", "Acme"),
            ("rx_speed", "20.0 Gb/s"),
            ("rx_lanes", "2"),
        ],
    );
    m.usb_device("2-3", "Display Hub", "09", "09", "10000", true);
    m.usb_device("2-3.2", "2.5G LAN", "00", "ff", "5000", true);
    m.report("port1.json", CHARGING_90W);
}

#[test]
fn reads_ports_devices_and_power() {
    let m = Machine::new();
    plug_in_usb4_display(&m);
    m.usb_device("3-1", "Pocket SSD", "00", "08", "5000", true);
    let obs = m.source().observe();

    assert!(obs.ports[&PortName("port1".into())].plugged);
    assert!(!obs.ports[&PortName("port0".into())].plugged);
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
            class: UsbClass::Hub,
            capability: usb3,
            link_kbps: 10_000_000
        }
    );
    assert_eq!(
        device(&usb("2-3.2")).kind,
        DeviceKind::Usb {
            class: UsbClass::Other,
            capability: usb3,
            link_kbps: 5_000_000
        }
    );
    // The hub is on a root-hub port; the LAN adapter behind it names it.
    let at_root = Attachment::AtRoot { linked_port: None };
    assert_eq!(device(&usb("2-3")).attachment, at_root);
    assert_eq!(display.attachment, at_root);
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
            class: UsbClass::Storage(Medium::Empty),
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
            class: UsbClass::Storage(Medium::Empty),
            capability: UsbCapability::SuperSpeed,
            link_kbps: 480_000
        }
    );
    assert_eq!(
        kind("3-2"),
        DeviceKind::Usb {
            class: UsbClass::Other,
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
        DeviceKind::Usb { class, .. } => class,
        DeviceKind::Usb4(_) => panic!("{id} is not USB"),
    };
    assert_eq!(class("3-1"), UsbClass::Storage(Medium::Inserted));
    assert_eq!(class("3-2"), UsbClass::Storage(Medium::Empty));
}

#[test]
fn dock_shows_its_own_card_and_one_for_its_stick_but_none_for_the_rest() {
    let m = Machine::new();
    let mut source = m.source();
    let mut tracker = Tracker::new(source.observe(), Instant::now());
    m.plug("port0");
    // The dock's hub has a USB 3 half (2-3) and a USB 2 half (3-1).
    m.usb_device("2-3", "Dock", "09", "09", "10000", true);
    m.usb_device("2-3.4", "SD Reader", "00", "08", "480", false);
    m.disk("2-3.4", "0");
    m.usb_device("3-1", "Dock", "09", "09", "480", false);
    m.usb_device("3-1.1", "Dock Audio", "00", "01", "12", false);
    m.usb_device("3-1.2", "Backup Stick", "00", "08", "480", false);
    m.disk("3-1.2", "31277232");
    let effects = tracker.observe(source.observe(), Instant::now());
    let shown: Vec<_> = effects
        .iter()
        .map(|effect| match effect {
            Effect::Show { id, card } => (
                id.about.clone(),
                card.headline.clone(),
                card.lines.clone(),
                card.tone,
            ),
            Effect::Hide { .. } => panic!("nothing to hide: {effects:?}"),
        })
        .collect();
    assert_eq!(
        shown,
        [
            (
                CardAbout::Port,
                "10 Gb/s".into(),
                vec!["Dock".into()],
                Tone::Good
            ),
            (
                CardAbout::Device(usb("3-1.2")),
                "480 Mb/s".into(),
                vec!["Backup Stick · USB 2.0".into()],
                Tone::Warning
            ),
        ]
    );
}

#[test]
fn cable_without_partner_is_not_a_plug() {
    let m = Machine::new();
    write(&m.typec().join("port0-cable"), &[("type", "passive")]);
    assert!(!m.source().observe().ports[&PortName("port0".into())].plugged);
}

#[test]
fn every_observed_port_has_its_firmware_position() {
    let m = Machine::new();
    write(
        &m.typec().join("port1/physical_location"),
        &[("horizontal_position", "left")],
    );
    let mut source = m.source();
    source.observe();
    let positions = source.firmware_positions();
    assert_eq!(positions[&PortName("port0".into())], None);
    assert_eq!(
        positions[&PortName("port1".into())].as_deref(),
        Some("left")
    );
}

#[test]
fn router_without_link_attributes_is_skipped() {
    let m = Machine::new();
    m.usb4_router("0-1", &[("generation", "4"), ("device_name", "Old Dock")]);
    assert!(m.source().observe().devices.is_empty());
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
        Attachment::AtRoot { .. } => panic!("{id} is behind the hub"),
    };
    assert!(built_in("2-3.1"));
    assert!(!built_in("2-3.2"));
}

#[test]
fn a_hub_that_cant_be_read_is_left_out_with_what_is_behind_it() {
    let m = Machine::new();
    // A speed the kernel never prints for a configured device.
    m.usb_device("2-3", "Dock", "09", "09", "unknown", true);
    m.usb_device("2-3.1", "Backup Stick", "00", "08", "480", false);
    let obs = m.source().observe();
    assert!(obs.devices.is_empty(), "{:?}", obs.devices.keys());
}

#[test]
fn unnamed_usb_device_gets_its_ids() {
    let m = Machine::new();
    m.usb_device("3-2", "", "00", "03", "12", false);
    let obs = m.source().observe();
    assert_eq!(obs.devices[&usb("3-2")].name, "USB device 1234:5678");
}

/// The whole pipeline: a reading before the plug, the plug, and the card.
#[test]
fn plugging_a_usb4_display_shows_its_card() {
    let m = Machine::new();
    let mut source = m.source();
    let read_at = Instant::now();
    let mut tracker = Tracker::new(source.observe(), read_at);
    let t0 = Instant::now();

    plug_in_usb4_display(&m);
    let effects = tracker.observe(source.observe(), t0);

    let [Effect::Show { id, card }] = effects.as_slice() else {
        panic!("expected one card, got {effects:?}");
    };
    assert_eq!((id.port.0.as_str(), &id.about), ("port1", &CardAbout::Port));
    assert_eq!(card.headline, "40 Gb/s");
    assert_eq!(card.lines, ["Display 27 · 2 × 20 Gb/s", "Charging at 90 W"]);
    assert_eq!(card.tone, Tone::Good);

    let hide_at = tracker.next_deadline(t0 + SETTLE).unwrap();
    let effects = tracker.tick(hide_at);
    assert_eq!(effects, vec![Effect::Hide { id: id.clone() }]);
}

#[test]
fn slow_drive_plugged_into_port0_warns() {
    let m = Machine::new();
    let mut source = m.source();
    let read_at = Instant::now();
    let mut tracker = Tracker::new(source.observe(), read_at);
    let t0 = Instant::now();

    m.plug("port0");
    m.usb_device("3-1", "Backup Stick", "00", "08", "480", false);
    let effects = tracker.observe(source.observe(), t0);
    let [Effect::Show { card, .. }] = effects.as_slice() else {
        panic!("expected one card, got {effects:?}");
    };
    assert_eq!(card.headline, "480 Mb/s");
    assert_eq!(card.lines, ["Backup Stick · USB 2.0"]);
    assert_eq!(card.tone, Tone::Warning);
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
        Attachment::AtRoot { linked_port: None }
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
        Attachment::AtRoot {
            linked_port: Some(PortName("port1".into()))
        }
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
    m.usb4_router("0-0", &[("generation", "4")]);
    m.usb4_router(
        "0-3",
        &[
            ("generation", "4"),
            ("device_name", "Dock"),
            ("rx_speed", "20.0 Gb/s"),
            ("rx_lanes", "2"),
        ],
    );
    let obs = m.source().observe();
    let dock = &obs.devices[&usb4("0-3")];
    assert_eq!(
        dock.attachment,
        Attachment::AtRoot {
            linked_port: Some(PortName("port0".into()))
        }
    );
    let link = Usb4Link {
        protocol: Some(Usb4Protocol::Usb4),
        lanes: 2,
        lane_kbps: 20_000_000,
    };
    assert_eq!(dock.kind, DeviceKind::Usb4(link));
}

/// The seam between the two modules: two ports plugged in the same reading,
/// and the kernel link decides which card shows the drive.
#[test]
fn linked_drive_lands_on_its_port_when_two_plug_at_once() {
    let m = Machine::new();
    let mut source = m.source();
    let read_at = Instant::now();
    let mut tracker = Tracker::new(source.observe(), read_at);

    m.plug("port0");
    m.plug("port1");
    m.root_port("2-1", "hotplug", Some("port0"));
    m.usb_device("2-1", "Pocket SSD", "00", "08", "10000", true);
    let effects = tracker.observe(source.observe(), Instant::now());

    let headline = |name: &str| {
        effects.iter().find_map(|e| match e {
            Effect::Show { id, card } if id.port.0 == name => Some(card.headline.clone()),
            _ => None,
        })
    };
    assert_eq!(headline("port0").as_deref(), Some("10 Gb/s"));
    assert_eq!(headline("port1").as_deref(), Some("Detecting …"));
}
