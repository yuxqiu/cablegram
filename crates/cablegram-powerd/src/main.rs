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

use cablegram_powerd::{SysfsPort, read_port_power, ucsi_connector_for_node};
use cablegram_report::{PortName, PortPower, write_report};
use clap::Parser;
use ucsi::{Command, Connector, PowerRole, Response};
use usbeehive::watch::{WaitResult, Watcher, WatcherConfig};
use usbeehive::{DeviceManager, TypeCPort};

const DEBUGFS: &str = "/sys/kernel/debug";
const UCSI_DEBUGFS: &str = "/sys/kernel/debug/usb/ucsi";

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
    let args = Args::parse();
    // The one failure that won't fix itself on a later uevent.
    if let Err(e) = fs::read_dir(DEBUGFS) {
        eprintln!(
            "cannot read {DEBUGFS} ({e}); cablegram-powerd must run as root with debugfs mounted"
        );
        return ExitCode::from(EXIT_CANNOT_RUN);
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &Args) -> io::Result<()> {
    fs::create_dir_all(&args.output_dir)?;
    // Subscribe before the first read, so no uevent falls between them.
    let mut watcher = Watcher::with_config(&WatcherConfig {
        subsystems: vec!["typec".into(), "power_supply".into()],
    })?;
    let mut manager = DeviceManager::new();
    let mut published = BTreeMap::new();
    publish(&mut manager, &args.output_dir, &mut published)?;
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
        publish(&mut manager, &args.output_dir, &mut published)?;
    }
}

/// Reads every port and rewrites every report, even unchanged ones: the
/// file's time tells cablegram the report was made after the plug it is
/// showing (an unplug and replug inside one debounce leaves the contents
/// unchanged). Errors are logged once, when they first appear.
fn publish(
    manager: &mut DeviceManager,
    output_dir: &Path,
    last: &mut BTreeMap<PortName, PortPower>,
) -> io::Result<()> {
    manager.refresh();
    for port in manager.typec_ports() {
        let name = PortName(port.port_name.clone());
        let power = port_power(port).unwrap_or_else(|message| PortPower::Error { message });
        if let PortPower::Error { message } = &power
            && last.get(&name) != Some(&power)
        {
            eprintln!("{}: {message}", name.0);
        }
        write_report(output_dir, &name, &power)?;
        last.insert(name, power);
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
    let debugfs_dir = ucsi_debugfs_dir(&port.sysfs_path)?;
    // The firmware's connected bit follows the partner (the device at the
    // other end), not a bare cable, so sysfs is compared on the same terms.
    let sysfs = if port.partner.is_some() {
        match port.current_power_role().as_str() {
            "sink" => SysfsPort::Plugged(PowerRole::Sink),
            "source" => SysfsPort::Plugged(PowerRole::Source),
            other => return Err(format!("unexpected power_role {other:?}")),
        }
    } else {
        SysfsPort::Unplugged
    };
    read_port_power(connector, sysfs, |cmd| send_command(&debugfs_dir, cmd))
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
    if port_node.parent() != Some(ucsi_node.as_path()) {
        return Err(format!(
            "{} isn't a child of the UCSI device's node {}",
            port_node.display(),
            ucsi_node.display()
        ));
    }
    let mut children = Vec::new();
    for entry in fs::read_dir(&ucsi_node).map_err(|e| format!("{}: {e}", ucsi_node.display()))? {
        let entry = entry.map_err(|e| format!("{}: {e}", ucsi_node.display()))?;
        // `file_type` doesn't follow symlinks, so `physical_node` and
        // `subsystem` links are skipped.
        if entry.file_type().is_ok_and(|t| t.is_dir()) && entry.path().join("path").exists() {
            children.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    let port_name = port_node
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    ucsi_connector_for_node(&port_name, children.iter().map(String::as_str))
}

/// The debugfs directory of the UCSI device that owns the port: named after
/// the port's parent device (e.g. `USBC000:00`).
fn ucsi_debugfs_dir(port_dir: &Path) -> Result<PathBuf, String> {
    let device = fs::read_link(port_dir.join("device")).map_err(|e| format!("device link: {e}"))?;
    let name = device.file_name().ok_or("device link has no name")?;
    let dir = Path::new(UCSI_DEBUGFS).join(name);
    if !dir.join("command").exists() {
        return Err(format!("{} has no UCSI command file", dir.display()));
    }
    Ok(dir)
}

/// Runs one command through debugfs. The kernel keeps a single response
/// slot per UCSI device (`struct ucsi_debugfs_entry`), so a command and its
/// response must not interleave with another writer's: every cablegram-powerd
/// process holds an exclusive lock on the `command` file for the pair.
fn send_command(debugfs_dir: &Path, cmd: Command) -> Result<Response, Box<dyn std::error::Error>> {
    let mut command = OpenOptions::new()
        .write(true)
        .open(debugfs_dir.join("command"))?;
    command.lock()?;
    command.write_all(format!("{:#x}\n", cmd.encode()).as_bytes())?;
    let text = fs::read_to_string(debugfs_dir.join("response"))?;
    Ok(Response::parse(&text)?)
}
