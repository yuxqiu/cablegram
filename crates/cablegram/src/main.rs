//! Shows a card at the screen edge when something is plugged into a USB-C
//! port. Wiring only: events in, `Tracker` decides, `Overlay` draws.

mod ui;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant};

use cablegram::observation::PortName;
use cablegram::placement::{self, Side};
use cablegram::sysfs_source::SysfsSource;
use cablegram::tracker::{Effect, Tracker};
use clap::Parser;
use gtk4::{self as gtk, gio, glib, prelude::*};
use usbeehive::watch::{Watcher, WatcherConfig};

/// Coalesces the burst of uevents one plug produces (CablePeek: `soon()`,
/// 0.1 s).
const DEBOUNCE: Duration = Duration::from_millis(100);

#[derive(Parser)]
struct Args {
    /// Screen edge for a port's card, e.g. `--side port1=left`. Overrides
    /// the firmware's physical_location.
    #[arg(long = "side", value_parser = parse_side)]
    sides: Vec<(PortName, Side)>,
    /// Where cablegram-powerd writes its reports.
    #[arg(long, default_value = cablegram_powerd::REPORT_DIR)]
    report_dir: PathBuf,
    /// Read hardware state from this tree instead of /sys (for tests).
    #[arg(long, default_value = "/sys", hide = true)]
    sysfs_root: PathBuf,
}

fn parse_side(arg: &str) -> Result<(PortName, Side), String> {
    let (port, side) = arg
        .split_once('=')
        .ok_or("expected PORT=left or PORT=right")?;
    Ok((PortName(port.to_string()), side.parse()?))
}

struct App {
    source: SysfsSource,
    tracker: Tracker,
    overlay: ui::Overlay,
    refresh_pending: bool,
    tick: Option<glib::SourceId>,
}

fn main() -> ExitCode {
    match run(Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cablegram: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Args) -> Result<(), String> {
    gtk::init().map_err(|e| format!("cannot start GTK: {e}"))?;
    if !gtk4_layer_shell::is_supported() {
        return Err("the compositor does not support the layer-shell protocol \
                    (GNOME doesn't; Sway, Hyprland, niri and KDE do)"
            .into());
    }

    let mut source = SysfsSource::new(&args.sysfs_root, &args.report_dir);
    // A reading's time is taken before it starts, here as in `step`.
    let read_at = Instant::now();
    let initial = source.observe();
    let firmware = initial
        .ports
        .iter()
        .map(|(name, port)| (name.clone(), port.firmware_position.clone()))
        .collect();
    let overrides: BTreeMap<_, _> = args.sides.into_iter().collect();
    let sides = placement::resolve_sides(&firmware, &overrides).map_err(|e| e.to_string())?;
    let app = Rc::new(RefCell::new(App {
        source,
        tracker: Tracker::new(initial, read_at),
        overlay: ui::Overlay::new(sides),
        refresh_pending: false,
        tick: None,
    }));

    let mut watcher = Watcher::with_config(&WatcherConfig {
        subsystems: vec!["usb".into(), "typec".into(), "thunderbolt".into()],
    })
    .map_err(|e| format!("cannot watch udev: {e}"))?;
    let on_uevent = app.clone();
    glib_unix::unix_fd_add_local(watcher.fd(), glib::IOCondition::IN, move |_, _| {
        watcher.drain();
        schedule_refresh(&on_uevent);
        glib::ControlFlow::Continue
    });

    // The helper rewrites its reports after every power change; that is a
    // reason to look again even without a uevent here.
    let monitor = gio::File::for_path(&args.report_dir)
        .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        .map_err(|e| format!("cannot watch {}: {e}", args.report_dir.display()))?;
    let on_report = app.clone();
    monitor.connect_changed(move |_, _, _, _| schedule_refresh(&on_report));

    eprintln!("cablegram: ready");
    glib::MainLoop::new(None, false).run();
    Ok(())
}

fn schedule_refresh(app: &Rc<RefCell<App>>) {
    if std::mem::replace(&mut app.borrow_mut().refresh_pending, true) {
        return;
    }
    let app = app.clone();
    glib::timeout_add_local_once(DEBOUNCE, move || {
        step(&app, |state, now| {
            state.refresh_pending = false;
            let observation = state.source.observe();
            state.tracker.observe(observation, now)
        });
    });
}

/// Runs one tracker step, draws its effects, and re-arms the timer for the
/// tracker's next deadline.
fn step(app: &Rc<RefCell<App>>, decide: fn(&mut App, Instant) -> Vec<Effect>) {
    let mut state = app.borrow_mut();
    let now = Instant::now();
    let effects = decide(&mut state, now);
    for effect in &effects {
        match effect {
            Effect::Show { port, card } => {
                // One line per card shown, so the journal says what the user saw.
                eprintln!("{}: {} | {}", port.0, card.headline, card.lines.join(" | "));
                state.overlay.show(port, card);
            }
            Effect::Hide { port } => state.overlay.hide(port),
        }
    }

    if let Some(old) = state.tick.take() {
        old.remove();
    }
    if let Some(deadline) = state.tracker.next_deadline(now) {
        // GLib timers count whole milliseconds and truncate; round up so the
        // tick never runs before its deadline.
        let delay = Duration::from_millis(
            deadline
                .saturating_duration_since(now)
                .as_micros()
                .div_ceil(1000) as u64,
        );
        let app_for_tick = app.clone();
        state.tick = Some(glib::timeout_add_local_once(delay, move || {
            step(&app_for_tick, |state, now| {
                // This timer has fired; its id is no longer valid to remove.
                state.tick = None;
                state.tracker.tick(now)
            });
        }));
    }
}
