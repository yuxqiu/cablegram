//! Root helper. For every Type-C port, asks the UCSI firmware through
//! debugfs for the power contract and the supplying side's profiles, and
//! writes the result to `<output-dir>/<port>.json`.
//! Refreshes after every `typec` or `power_supply` uevent, rediscovering
//! ports each time, so it also works when started before the UCSI driver.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use cablegram_powerd::{
    AcpiChild, SysfsPort, acpi_status, read_port_power, ucsi_connector_for_node,
};
use cablegram_report::{PortName, PortPower, write_report};
use clap::Parser;
use ucsi::{Command, Connector, Response};
use usbeehive::watch::{WaitResult, Watcher, WatcherConfig};
use usbeehive::{DeviceManager, TypeCPort};

/// Where debugfs is mounted; UCSI devices are under `usb/ucsi/<device>`
/// (drivers/usb/typec/ucsi/debugfs.c).
const DEBUGFS: &str = "/sys/kernel/debug";

/// One plug produces a burst of uevents (partner, power supply, PD) spread
/// over a few hundred ms; refresh once the burst is over. 500 ms is the
/// debounce usbeehive's own `--watch` uses (usbeehive 0.12.1 `main.rs`).
const DEBOUNCE: Duration = Duration::from_millis(500);

#[derive(Parser)]
struct Args {
    #[arg(long, default_value = cablegram_report::REPORT_DIR)]
    output_dir: PathBuf,
    /// Write the reports once and exit instead of watching for changes.
    #[arg(long)]
    once: bool,
}

/// Exit status when the helper cannot run on this machine at all; the
/// NixOS module tells systemd not to restart on it.
const EXIT_CANNOT_RUN: u8 = 2;

fn main() -> ExitCode {
    cablegram_report::log_setup::init("cablegram-powerd");
    let args = Args::parse();
    if let Err(reason) = check_can_run() {
        log::error!("can't run here: {reason}");
        return ExitCode::from(EXIT_CANNOT_RUN);
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log::error!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// The failures that no later uevent fixes: debugfs not mounted, kernel
/// lockdown, or no access to debugfs (not root). Without the lockdown file
/// (no lockdown LSM, or securityfs not mounted) lockdown is taken as off;
/// if it is on after all, each port's report carries the open error.
fn check_can_run() -> Result<(), String> {
    let mountinfo = fs::read_to_string("/proc/self/mountinfo")
        .map_err(|e| format!("/proc/self/mountinfo: {e}"))?;
    if !cablegram_powerd::debugfs_mounted_at(&mountinfo, DEBUGFS) {
        return Err(format!("debugfs isn't mounted at {DEBUGFS}"));
    }
    if let Ok(lockdown) = fs::read_to_string("/sys/kernel/security/lockdown")
        && let Some(mode) = cablegram_powerd::blocking_lockdown(&lockdown)
    {
        return Err(format!(
            "kernel lockdown ({mode}) blocks writing to debugfs"
        ));
    }
    fs::read_dir(DEBUGFS).map_err(|e| format!("cannot read {DEBUGFS} ({e}); run it as root"))?;
    Ok(())
}

fn run(args: &Args) -> io::Result<()> {
    fs::create_dir_all(&args.output_dir)?;
    // Subscribe before the first read, so no uevent falls between them.
    let mut watcher = Watcher::with_config(&WatcherConfig {
        subsystems: vec!["typec".into(), "power_supply".into()],
    })?;
    let mut manager = DeviceManager::new();
    let mut previous = BTreeMap::new();
    publish(&mut manager, &args.output_dir, &mut previous)?;
    if args.once {
        return Ok(());
    }
    loop {
        if let WaitResult::Interrupted = watcher.wait(None) {
            continue;
        }
        watcher.drain();
        while let WaitResult::Readable = watcher.wait(Some(DEBOUNCE)) {
            watcher.drain();
        }
        publish(&mut manager, &args.output_dir, &mut previous)?;
    }
}

/// Reads every port and rewrites every report, even unchanged ones: the
/// file's time tells cablegram the report was made after the plug it is
/// showing (an unplug and replug inside one debounce leaves the contents
/// unchanged). Errors are logged once, when they first appear: the helper
/// reads again on every `power_supply` uevent, which a laptop's battery
/// sends by itself, so a lasting firmware error would otherwise repeat
/// while nothing is plugged.
fn publish(
    manager: &mut DeviceManager,
    output_dir: &Path,
    previous: &mut BTreeMap<PortName, PortPower>,
) -> io::Result<()> {
    manager.refresh();
    for port in manager.typec_ports() {
        // usbeehive lists the `portN` entries of /sys/class/typec only.
        let Some(name) = PortName::parse(&port.port_name) else {
            continue;
        };
        let power = port_power(port).unwrap_or_else(|message| PortPower::Error { message });
        if let PortPower::Error { message } = &power
            && previous.get(&name) != Some(&power)
        {
            log::warn!("{name}: {message}");
        }
        write_report(output_dir, &name, &power)?;
        previous.insert(name, power);
    }
    Ok(())
}

/// The power report for one `/sys/class/typec` port. Starting from the
/// sysfs port, it finds the same socket in the firmware's terms: its UCSI
/// connector number and the debugfs files of the UCSI device that owns it.
/// It then asks the firmware about that connector. What sysfs says is
/// plugged in is passed along so `read_port_power` can reject a firmware
/// answer that disagrees with it.
fn port_power(port: &TypeCPort) -> Result<PortPower, String> {
    let connector = ucsi_connector(&port.sysfs_path)?;
    let debugfs = UcsiDebugfs::for_port(&port.sysfs_path)?;
    let sysfs = SysfsPort::new(port.partner.is_some(), &port.current_power_role())?;
    read_port_power(connector, sysfs, |cmd| debugfs.send(cmd))
}

/// The UCSI connector behind a Type-C port: the port's `firmware_node` is
/// one of the ACPI child devices of the UCSI device, and its position among
/// them is the connector number (`ucsi_connector_for_node`). ACPI child
/// devices are the subdirectories with a `path` file (the namespace path);
/// `power/` and `wakeup/` have none.
fn ucsi_connector(port_dir: &Path) -> Result<Connector, String> {
    let canonical =
        |link: PathBuf| fs::canonicalize(&link).map_err(|e| format!("{}: {e}", link.display()));
    let port_node = canonical(port_dir.join("firmware_node"))?;
    let ucsi_node = canonical(port_dir.join("device/firmware_node"))?;
    let mut children = Vec::new();
    for entry in fs::read_dir(&ucsi_node).map_err(|e| format!("{}: {e}", ucsi_node.display()))? {
        let entry = entry.map_err(|e| format!("{}: {e}", ucsi_node.display()))?;
        // `file_type` doesn't follow symlinks, so `physical_node` and
        // `subsystem` links are skipped.
        if entry.file_type().is_ok_and(|t| t.is_dir()) && entry.path().join("path").exists() {
            // `status` exists only for a device with `_STA`.
            let status_file = entry.path().join("status");
            let status = match fs::read_to_string(&status_file) {
                Ok(text) => Some(
                    acpi_status(&text).map_err(|e| format!("{}: {e}", status_file.display()))?,
                ),
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => return Err(format!("{}: {e}", status_file.display())),
            };
            children.push((entry.file_name().to_string_lossy().into_owned(), status));
        }
    }
    let port_name = port_node
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("{}: has no ACPI device name", port_node.display()))?;
    let children = children.iter().map(|(name, status)| AcpiChild {
        name,
        status: *status,
    });
    ucsi_connector_for_node(port_name, children)
}

/// The debugfs files of one UCSI device: `command` takes a command and
/// `response` holds the answer.
struct UcsiDebugfs {
    dir: PathBuf,
}

impl UcsiDebugfs {
    /// The UCSI device that owns the port: its debugfs directory is named
    /// after the port's parent device (e.g. `USBC000:00`).
    fn for_port(port_dir: &Path) -> Result<Self, String> {
        let device =
            fs::read_link(port_dir.join("device")).map_err(|e| format!("device link: {e}"))?;
        let name = device.file_name().ok_or("device link has no name")?;
        let dir = Path::new(DEBUGFS).join("usb/ucsi").join(name);
        if !dir.join("command").exists() {
            return Err(format!("{} has no UCSI command file", dir.display()));
        }
        Ok(UcsiDebugfs { dir })
    }

    /// Runs one command. The kernel keeps a single response slot per UCSI
    /// device (`struct ucsi_debugfs_entry`), so a command and its response
    /// must not interleave with another writer's: every cablegram-powerd
    /// process holds an exclusive lock on the `command` file for the pair.
    fn send(&self, cmd: Command) -> Result<Response, Box<dyn std::error::Error>> {
        let mut command = OpenOptions::new()
            .write(true)
            .open(self.dir.join("command"))?;
        command.lock()?;
        command.write_all(format!("{:#x}\n", cmd.encode()).as_bytes())?;
        let text = fs::read_to_string(self.dir.join("response"))?;
        Ok(Response::parse(&text)?)
    }
}
