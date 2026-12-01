//! Shows a card at the screen edge when something is plugged into a USB-C
//! port. Wiring only: events in, `Tracker` decides, `view` draws.

mod view;

use std::cell::RefCell;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant};

use cablegram::input::Source;
use cablegram::model::backdrop::{self, Backdrop};
use cablegram::model::placement::{self, SideError, Sides};
use cablegram::model::tracker::{Effect, Tracker};
use cablegram::settings::{self, Args, Settings};
use clap::Parser;
use gtk4::{self as gtk, gio, glib, prelude::*};
use usbeehive::watch::{Watcher, WatcherConfig};

/// Coalesces the burst of uevents one plug produces (CablePeek: `soon()`,
/// 0.1 s).
const DEBOUNCE: Duration = Duration::from_millis(100);

struct App {
    source: Source,
    tracker: Tracker,
    sides: Sides,
    overlay: view::Overlay,
    refresh_pending: bool,
    main_loop: glib::MainLoop,
    /// Why the main loop was stopped, for `run` to return.
    fatal: Option<String>,
    tick: Option<glib::SourceId>,
}

/// Why the popup stopped.
enum Failure {
    /// Restarting won't help until the setup changes: the Home Manager
    /// service doesn't restart on `EXIT_CANNOT_RUN`.
    CannotRun(String),
    /// Anything else, which a restart may fix.
    Stopped(String),
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure::Stopped(message)
    }
}

/// Exit status for `Failure::CannotRun`, as for cablegram-powerd.
const EXIT_CANNOT_RUN: u8 = 2;

fn main() -> ExitCode {
    match load_settings(Args::parse()).and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::CannotRun(e)) => {
            eprintln!("cablegram: {e}");
            ExitCode::from(EXIT_CANNOT_RUN)
        }
        Err(Failure::Stopped(e)) => {
            eprintln!("cablegram: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The settings from `args` and the config file. A bad setting or an
/// unreadable file needs the user to fix it, so a restart won't help.
fn load_settings(args: Args) -> Result<Settings, Failure> {
    let cannot_run = |e: settings::SettingsError| Failure::CannotRun(e.to_string());
    let file = args.config_file(dirs::config_dir()).map_err(cannot_run)?;
    let file_settings =
        settings::parse_config(&file, std::fs::read_to_string(file.path())).map_err(cannot_run)?;
    Ok(settings::resolve(args, file_settings))
}

fn run(settings: Settings) -> Result<(), Failure> {
    gtk::init().map_err(|e| format!("cannot start GTK: {e}"))?;
    if !gtk4_layer_shell::is_supported() {
        return Err(Failure::CannotRun(
            "the compositor does not support the layer-shell protocol \
             (GNOME doesn't; Sway, Hyprland, niri and KDE do)"
                .into(),
        ));
    }

    // Subscribe before the first reading, so no change falls between them;
    // events queue until the main loop runs. `block` brings the disks of
    // storage devices: usb-storage adds them after its scan delay, after the
    // `usb` events, and a card reader reports a medium going in or out as a
    // `change` of its disk.
    let mut watcher = Watcher::with_config(&WatcherConfig {
        subsystems: vec![
            "usb".into(),
            "typec".into(),
            "thunderbolt".into(),
            "block".into(),
        ],
    })
    .map_err(|e| format!("cannot watch udev: {e}"))?;
    // The helper rewrites its reports after every power change; that is a
    // reason to look again even without a uevent here.
    let monitor = gio::File::for_path(&settings.report_dir)
        .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        .map_err(|e| format!("cannot watch {}: {e}", settings.report_dir.display()))?;

    let mut source = Source::new(&settings.sysfs_root, &settings.report_dir);
    // A reading's time is taken before it starts, here as in `step`.
    let read_at = Instant::now();
    let (initial, firmware) = source.first_reading();
    let sides = placement::resolve_sides(&firmware, &settings.sides).map_err(|e| match e {
        // Needs a side setting; a restart reads the same firmware.
        SideError::Unknown { .. } => Failure::CannotRun(e.to_string()),
        // The port may still appear, once the Type-C driver has loaded.
        SideError::NoSuchPort(_) => Failure::Stopped(e.to_string()),
    })?;
    let backdrop = backdrop(settings.blur);
    let app = Rc::new(RefCell::new(App {
        source,
        tracker: Tracker::new(initial, read_at),
        sides,
        overlay: view::Overlay::new(backdrop, backdrop.fill(settings.opacity), settings.monitors),
        refresh_pending: false,
        main_loop: glib::MainLoop::new(None, false),
        fatal: None,
        tick: None,
    }));

    let on_uevent = app.clone();
    glib_unix::unix_fd_add_local(watcher.fd(), glib::IOCondition::IN, move |_, _| {
        watcher.drain();
        schedule_refresh(&on_uevent);
        glib::ControlFlow::Continue
    });

    let on_report = app.clone();
    monitor.connect_changed(move |_, _, _, _| schedule_refresh(&on_report));

    // Monitors plugged in or out, or learning their names, change where the
    // cards show.
    let on_monitors = app.clone();
    view::watch_monitors(move || on_monitors.borrow_mut().overlay.sync_monitors());

    eprintln!("cablegram: ready");
    let main_loop = app.borrow().main_loop.clone();
    main_loop.run();
    match app.borrow_mut().fatal.take() {
        Some(error) => Err(Failure::Stopped(error)),
        None => Ok(()),
    }
}

/// The cards' backdrop: blurred if `blur` asks for it and every part of the
/// chain can do it, otherwise plain, with the reason logged.
fn backdrop(blur: bool) -> Backdrop {
    if !blur {
        return Backdrop::Plain;
    }
    let gtk_version = (gtk::major_version(), gtk::minor_version());
    let gdk_wayland_disable = std::env::var("GDK_WAYLAND_DISABLE").ok();
    let checked = backdrop::check_gtk(gtk_version, gdk_wayland_disable.as_deref())
        .map_err(|blocker| blocker.to_string())
        .and_then(|()| view::blur_probe::probe())
        .and_then(|compositor| {
            backdrop::check_compositor(compositor).map_err(|blocker| blocker.to_string())
        });
    match checked {
        Ok(()) => Backdrop::Blurred,
        Err(reason) => {
            eprintln!("cablegram: drawing the cards without blur: {reason}");
            Backdrop::Plain
        }
    }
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
            if let Some(port) = state.sides.unplaced(observation.ports.keys()) {
                // Sides are resolved once, at startup. Under the Home Manager
                // service, the restart resolves them again with this port.
                state.fatal = Some(format!(
                    "{port} appeared after startup; exiting so a restart can place it"
                ));
                state.main_loop.quit();
                return Vec::new();
            }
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
                // One line per card shown, so the journal says what the user
                // saw.
                eprintln!("{port}: {card}");
                let side = state
                    .sides
                    .side(port)
                    .expect("every port in a reading has a side: schedule_refresh exits otherwise");
                state.overlay.show(port, side, card);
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
                .saturating_duration_since(Instant::now())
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
