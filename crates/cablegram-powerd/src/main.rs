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

use cablegram_powerd::{PortName, PortPower, SysfsPort, read_port_power, write_report};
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
    #[arg(long, default_value = cablegram_powerd::REPORT_DIR)]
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

fn port_power(port: &TypeCPort) -> Result<PortPower, String> {
    let connector = ucsi_connector(&port.sysfs_path)?;
    let debugfs_dir = ucsi_debugfs_dir(&port.sysfs_path)?;
    let sysfs = if cablegram_powerd::is_plugged(port) {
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

/// The UCSI connector behind a Type-C port. The kernel gives connector N
/// the N-th child firmware node of the UCSI device, or the child whose
/// `reg` property is N − 1 (`ucsi.c`, `ucsi_find_fwnode`), and exposes that
/// node as the port's `firmware_node`. This reads the node's ACPI `_ADR`,
/// which equals that position on the test laptop (`port0` → 1, `port1` → 2);
/// other firmware may number differently `[unverified]`. A wrong mapping is
/// caught by the connected and power-role check in `read_port_power`
/// whenever the ports differ in either.
fn ucsi_connector(port_dir: &Path) -> Result<Connector, String> {
    let adr_file = port_dir.join("firmware_node/adr");
    let text = fs::read_to_string(&adr_file).map_err(|e| format!("{}: {e}", adr_file.display()))?;
    text.trim()
        .strip_prefix("0x")
        .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        .and_then(Connector::new)
        .ok_or_else(|| format!("no UCSI connector for _ADR {:?}", text.trim()))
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
