//! The fixture the integration tests share: a hand-built sysfs tree and
//! report directory (`Machine`), and what the code under test logs
//! (`logged`). Identifiers are made up. Each test file uses part of it.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use tempfile::TempDir;

use cablegram::input::Source;
use cablegram::input::sysfs::SysfsReader;
use cablegram::model::observation::DeviceId;

pub fn usb(bus_port: &str) -> DeviceId {
    DeviceId::Usb {
        bus_port: bus_port.into(),
    }
}

pub fn usb4(name: &str) -> DeviceId {
    DeviceId::Usb4 { name: name.into() }
}

/// A Binary Object Store (`bos_descriptors`, USB 3.2 §9.6.2): the BOS
/// header, then a USB 2.0 Extension capability, then, for a SuperSpeed
/// device, a SuperSpeed capability listing Full, High and Gen 1 speeds.
pub fn bos(superspeed: bool) -> Vec<u8> {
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

pub fn write(dir: &Path, attrs: &[(&str, &str)]) {
    fs::create_dir_all(dir).unwrap();
    for (name, value) in attrs {
        fs::write(dir.join(name), format!("{value}\n")).unwrap();
    }
}

/// What the code under test logs, kept per thread: tests run in parallel,
/// each on its own thread, and the logger is one for the process.
pub mod logged {
    use std::cell::RefCell;

    thread_local! {
        static LINES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    struct Capture;

    impl log::Log for Capture {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }

        fn log(&self, record: &log::Record) {
            LINES.with(|lines| lines.borrow_mut().push(record.args().to_string()));
        }

        fn flush(&self) {}
    }

    static CAPTURE: Capture = Capture;

    /// Captures from here on what this thread logs.
    pub fn start() {
        // Only the first call in the process sets it; later ones find it set.
        if log::set_logger(&CAPTURE).is_ok() {
            log::set_max_level(log::LevelFilter::Trace);
        }
        LINES.with(|lines| lines.borrow_mut().clear());
    }

    /// What this thread logged since `start`.
    pub fn take() -> Vec<String> {
        LINES.with(|lines| std::mem::take(&mut *lines.borrow_mut()))
    }
}

/// A fake machine: two Type-C ports and two USB root hubs.
pub struct Machine {
    pub sysfs: TempDir,
    pub reports: TempDir,
}

impl Machine {
    pub fn new() -> Self {
        let m = Machine {
            sysfs: tempfile::tempdir().unwrap(),
            reports: tempfile::tempdir().unwrap(),
        };
        for port in ["port0", "port1"] {
            write(&m.typec().join(port), &[]);
        }
        for bus in ["2", "3"] {
            write(
                &m.usb().join(format!("usb{bus}")),
                &[
                    ("idVendor", "1d6b"),
                    ("idProduct", "0003"),
                    ("bDeviceClass", "09"),
                    ("speed", "10000"),
                ],
            );
            // The root hub's interface, which holds its ports.
            fs::create_dir_all(m.usb().join(format!("usb{bus}/{bus}-0:1.0"))).unwrap();
        }
        m
    }

    pub fn typec(&self) -> PathBuf {
        self.sysfs.path().join("class/typec")
    }

    pub fn usb(&self) -> PathBuf {
        self.sysfs.path().join("bus/usb/devices")
    }

    pub fn plug(&self, port: &str) {
        write(
            &self.typec().join(format!("{port}-partner")),
            &[("type", "")],
        );
    }

    pub fn usb_device(
        &self,
        bus_port: &str,
        product: &str,
        class: &str,
        interface_class: &str,
        speed: &str,
        superspeed: bool,
    ) {
        let dir = self.usb().join(bus_port);
        // A device on a root hub hangs from a root-hub port the user can
        // plug into, unless the test wired its port already; behind a hub,
        // from the hub's port `<hub>:1.0/<hub>-portN`.
        if let Some((hub, n)) = bus_port.rsplit_once('.') {
            let port = self.usb().join(format!("{hub}/{hub}:1.0/{hub}-port{n}"));
            fs::create_dir_all(&port).unwrap();
            fs::create_dir_all(&dir).unwrap();
            std::os::unix::fs::symlink(port, dir.join("port")).unwrap();
        } else if !dir.join("port").exists() {
            self.root_port(bus_port, "hotplug", None);
        }
        write(
            &dir,
            &[
                ("idVendor", "1234"),
                ("idProduct", "5678"),
                ("bDeviceClass", class),
                ("product", product),
                ("speed", speed),
                // The kernel gives every USB device these; a test sets
                // them after this where it matters.
                ("removable", "unknown"),
                ("authorized", "1"),
            ],
        );
        fs::write(dir.join("bos_descriptors"), bos(superspeed)).unwrap();
        write(
            &dir.join(format!("{bus_port}:1.0")),
            &[("bInterfaceClass", interface_class)],
        );
        // The hub port links back to the device on it.
        let port = fs::canonicalize(dir.join("port")).unwrap();
        std::os::unix::fs::symlink(&dir, port.join("device")).unwrap();
    }

    /// Gives the storage device `bus_port` a disk of `sectors` 512-byte
    /// sectors, where usb-storage puts it:
    /// `<interface>/host0/target0:0:0/0:0:0:0/block/sda/size`.
    /// The SCSI target holds, besides its unit, what every kernel device
    /// has: a `uevent` file and a `power` directory (drivers/base/core.c).
    pub fn disk(&self, bus_port: &str, sectors: &str) {
        let target = self
            .usb()
            .join(bus_port)
            .join(format!("{bus_port}:1.0/host0/target0:0:0"));
        write(&target, &[("uevent", "DEVTYPE=scsi_target")]);
        fs::create_dir_all(target.join("power")).unwrap();
        write(&target.join("0:0:0:0/block/sda"), &[("size", sectors)]);
    }

    /// Wires the root-hub device `bus_port` (e.g. `3-5`) to its root-hub
    /// port the way the kernel does: a `port` link in the device directory
    /// to the port directory, which has `connect_type` and, when the
    /// firmware's _PLD data matches, a `connector` link to a Type-C port.
    pub fn root_port(&self, bus_port: &str, connect_type: &str, connector: Option<&str>) {
        let port_dir = self.root_port_dir(bus_port);
        write(&port_dir, &[("connect_type", connect_type)]);
        if let Some(typec) = connector {
            std::os::unix::fs::symlink(self.typec().join(typec), port_dir.join("connector"))
                .unwrap();
        }
        let device_dir = self.usb().join(bus_port);
        fs::create_dir_all(&device_dir).unwrap();
        std::os::unix::fs::symlink(&port_dir, device_dir.join("port")).unwrap();
    }

    /// The directory of the root-hub port that `bus_port` (e.g. `3-5`) is
    /// on: `usb3/3-0:1.0/usb3-port5`.
    pub fn root_port_dir(&self, bus_port: &str) -> PathBuf {
        let (bus, port) = bus_port.split_once('-').unwrap();
        self.usb()
            .join(format!("usb{bus}/{bus}-0:1.0/usb{bus}-port{port}"))
    }

    /// Pairs two root-hub ports as one socket's USB 2 and USB 3 halves, the
    /// way the kernel does: a `peer` link in each to the other.
    pub fn peer(&self, a: &str, b: &str) {
        let (a, b) = (self.root_port_dir(a), self.root_port_dir(b));
        std::os::unix::fs::symlink(&b, a.join("peer")).unwrap();
        std::os::unix::fs::symlink(&a, b.join("peer")).unwrap();
    }

    pub fn usb4_router(&self, route: &str, attrs: &[(&str, &str)]) {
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
    pub fn report(&self, file: &str, json: &str) {
        let path = self.reports.path().join(file);
        fs::write(&path, json).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now())
            .unwrap();
    }

    /// What reading sysfs logged.
    pub fn sysfs_warnings(&self) -> Vec<String> {
        logged::start();
        SysfsReader::new(self.sysfs.path()).read();
        logged::take()
    }

    pub fn source(&self) -> Source {
        Source::new(self.sysfs.path(), self.reports.path())
    }
}

pub const CHARGING_90W: &str = r#"{"state":"contract","role":"sink",
  "contract":{"rdo":537332162,"source_pdos":[{"type":"fixed","voltage_mv":5000,"max_current_ma":3000},{"type":"fixed","voltage_mv":20000,"max_current_ma":4500}]}}"#;

pub fn plug_in_usb4_display(m: &Machine) {
    m.plug("port1");
    m.usb4_router("0-0", &[]);
    m.usb4_router(
        "0-1",
        &[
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
