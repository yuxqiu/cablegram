//! The I/O layer against a hand-built sysfs tree and report directory, and
//! the whole pure pipeline (source → tracker → card) on top of it.
//! Identifiers are made up.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use cablegram::card::Tone;
use cablegram::observation::{DeviceId, DeviceKind, PortName};
use cablegram::sysfs_source::SysfsSource;
use cablegram::tracker::{Effect, SETTLE, Tracker};

/// A scratch directory removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir()
            .join(format!("cablegram-{label}-{}-{n}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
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
        let m = Machine { sysfs: TempDir::new("sysfs"), reports: TempDir::new("reports") };
        for port in ["port0", "port1"] {
            write(&m.typec().join(port), &[("data_role", "[host]"), ("power_role", "[sink]")]);
        }
        for bus in ["usb2", "usb3"] {
            write(
                &m.usb().join(bus),
                &[("idVendor", "1d6b"), ("idProduct", "0003"), ("bDeviceClass", "09"), ("speed", "10000")],
            );
        }
        m
    }

    fn typec(&self) -> PathBuf {
        self.sysfs.0.join("class/typec")
    }

    fn usb(&self) -> PathBuf {
        self.sysfs.0.join("bus/usb/devices")
    }

    fn plug(&self, port: &str) {
        write(&self.typec().join(format!("{port}-partner")), &[("type", "")]);
    }

    fn usb_device(&self, bus_port: &str, product: &str, class: &str, interface_class: &str, speed: &str) {
        let dir = self.usb().join(bus_port);
        write(
            &dir,
            &[("idVendor", "1234"), ("idProduct", "5678"), ("bDeviceClass", class), ("product", product), ("speed", speed)],
        );
        write(&dir.join(format!("{bus_port}:1.0")), &[("bInterfaceClass", interface_class)]);
    }

    fn usb4_router(&self, route: &str, attrs: &[(&str, &str)]) {
        write(&self.sysfs.0.join("bus/thunderbolt/devices").join(route), attrs);
    }

    /// Writes a report stamped with the exact current time. File systems
    /// stamp new files from a coarse clock (tmpfs: the last timer tick), which
    /// can fall before a reading taken a moment earlier; the helper's real
    /// writes come at least its 500 ms debounce after a plug.
    fn report(&self, file: &str, json: &str) {
        let path = self.reports.0.join(file);
        fs::write(&path, json).unwrap();
        fs::File::options().write(true).open(&path).unwrap().set_modified(SystemTime::now()).unwrap();
    }

    fn source(&self) -> SysfsSource {
        SysfsSource::new(&self.sysfs.0, &self.reports.0)
    }
}

const CHARGING_90W: &str = r#"{"state":"contract","role":"sink",
  "contract":{"object_position":4,"voltage_mv":20000,"current_ma":4500},
  "source_pdos":[{"type":"fixed","voltage_mv":20000,"max_current_ma":4500}]}"#;

fn plug_in_usb4_display(m: &Machine) {
    m.plug("port1");
    m.usb4_router("0-0", &[("generation", "4")]);
    m.usb4_router(
        "0-1",
        &[("generation", "4"), ("device_name", "Display 27"), ("vendor_name", "Acme"), ("rx_speed", "20.0 Gb/s"), ("rx_lanes", "2")],
    );
    m.usb_device("2-3", "Display Hub", "09", "09", "10000");
    m.usb_device("2-3.2", "2.5G LAN", "00", "ff", "5000");
    m.report("port1.json", CHARGING_90W);
}

#[test]
fn reads_ports_devices_and_power() {
    let m = Machine::new();
    plug_in_usb4_display(&m);
    m.usb_device("3-1", "Pocket SSD", "00", "08", "5000");
    let obs = m.source().observe();

    assert!(obs.ports[&PortName("port1".into())].plugged);
    assert!(!obs.ports[&PortName("port0".into())].plugged);
    let reports = obs.reports.as_ref().unwrap();
    assert!(reports.contains_key(&PortName("port1".into())));
    assert!(!reports.contains_key(&PortName("port0".into())));

    let device = |id: &str| obs.devices[&DeviceId(id.into())].clone();
    assert_eq!(device("usb4:0-1").kind, DeviceKind::Usb4);
    assert_eq!(device("usb4:0-1").name, "Display 27");
    assert_eq!(device("usb4:0-1").link_kbps, 40_000_000);
    assert_eq!(device("usb:2-3").kind, DeviceKind::Usb);
    assert_eq!(device("usb:2-3.2").kind, DeviceKind::Usb);
    assert_eq!(device("usb:3-1").kind, DeviceKind::UsbStorage);
    // Root hubs and the host router are not devices.
    assert!(!obs.devices.contains_key(&DeviceId("usb:usb2".into())));
    assert!(!obs.devices.contains_key(&DeviceId("usb4:0-0".into())));
}

#[test]
fn missing_report_dir_means_helper_not_running() {
    let m = Machine::new();
    fs::remove_dir_all(&m.reports.0).unwrap();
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
    m.report("port0.json.tmp", CHARGING_90W);
    let obs = m.source().observe();
    let reports = obs.reports.unwrap();
    assert_eq!(reports.keys().collect::<Vec<_>>(), vec![&PortName("port0".into())]);
}

#[test]
fn low_speed_device_keeps_its_fraction() {
    let m = Machine::new();
    m.usb_device("3-3", "Keyboard", "00", "03", "1.5");
    let obs = m.source().observe();
    assert_eq!(obs.devices[&DeviceId("usb:3-3".into())].link_kbps, 1_500);
}

#[test]
fn cable_without_partner_is_not_a_plug() {
    let m = Machine::new();
    write(&m.typec().join("port0-cable"), &[("type", "passive")]);
    assert!(!m.source().observe().ports[&PortName("port0".into())].plugged);
}

#[test]
fn router_without_link_attributes_is_skipped() {
    let m = Machine::new();
    m.usb4_router("0-1", &[("generation", "4"), ("device_name", "Old Dock")]);
    assert!(m.source().observe().devices.is_empty());
}

#[test]
fn unnamed_usb_device_gets_its_ids() {
    let m = Machine::new();
    m.usb_device("3-2", "", "00", "03", "12");
    let obs = m.source().observe();
    assert_eq!(obs.devices[&DeviceId("usb:3-2".into())].name, "USB device 1234:5678");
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

    let [Effect::Show { port, card }] = effects.as_slice() else {
        panic!("expected one card, got {effects:?}");
    };
    assert_eq!(port.0, "port1");
    assert_eq!(card.headline, "40 Gb/s");
    assert_eq!(card.lines, vec!["Display 27 · USB4 · charging at 90 W"]);
    assert_eq!(card.tone, Tone::Good);

    let hide_at = tracker.next_deadline(t0 + SETTLE).unwrap();
    let effects = tracker.tick(hide_at);
    assert_eq!(effects, vec![Effect::Hide { port: PortName("port1".into()) }]);
}

#[test]
fn slow_drive_plugged_into_port0_warns() {
    let m = Machine::new();
    let mut source = m.source();
    let read_at = Instant::now();
    let mut tracker = Tracker::new(source.observe(), read_at);
    let t0 = Instant::now();

    m.plug("port0");
    m.usb_device("3-1", "Backup Stick", "00", "08", "480");
    let effects = tracker.observe(source.observe(), t0);
    let [Effect::Show { card, .. }] = effects.as_slice() else {
        panic!("expected one card, got {effects:?}");
    };
    assert_eq!(card.headline, "480 Mb/s");
    assert_eq!(card.lines[0], "Backup Stick · USB 2.0 · 100 GB in about 42 min");
    assert_eq!(card.tone, Tone::Warning);
}
