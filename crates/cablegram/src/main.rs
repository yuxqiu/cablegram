//! Shows a card at the screen edge when something is plugged into a USB-C
//! port. Wiring only: events in, `Tracker` decides, `view` draws. Runs as an
//! iced_exwlshell daemon: udev, the report directory, timers and the
//! surfaces' frames are its messages.

mod view;
mod watch;

use std::cell::Cell;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use cablegram::input::Source;
use cablegram::model::backdrop::Backdrop;
use cablegram::model::placement::{self, SideError, Sides};
use cablegram::model::stack::{Shown, Stack};
use cablegram::model::tracker::{Effect, Tracker};
use cablegram::settings::{self, Args, Settings};
use clap::Parser;
use iced::{Color, Element, Font, Subscription, Task, window};
use iced_exwlshell::settings::{ExWlSettings, LayerShellSettings, StartMode};
use iced_exwlshell::to_exwlshell_message;
use iced_wayland_subscriber::shell::{ShellEvent, ShellReceiver};
use view::{EdgeSurfaces, OutputChange, Style, SurfaceChange};
use watch::WatchError;
use wayland_client::{ConnectError, Connection};

/// Coalesces the burst of uevents one plug produces (CablePeek: `soon()`,
/// 0.1 s).
const DEBOUNCE: Duration = Duration::from_millis(100);

/// Why the popup stopped.
enum Failure {
    /// Restarting won't help until the setup changes: the Home Manager
    /// service doesn't restart on its status, 2.
    CannotRun(String),
    /// Anything else, which a restart may fix.
    Stopped(String),
}

impl Failure {
    /// Logs why the popup stopped and gives its exit status: 2 when it
    /// can't run, as for cablegram-powerd, 1 otherwise.
    fn report(&self) -> u8 {
        let (status, message) = match self {
            Failure::CannotRun(message) => (2, message),
            Failure::Stopped(message) => (1, message),
        };
        eprintln!("cablegram: {message}");
        status
    }
}

fn main() -> ExitCode {
    view::startup::prefer_low_power_gpu();
    if std::env::var_os("RUST_LOG").is_some() {
        env_logger::init();
    }
    match load_settings(Args::parse())
        .and_then(prepare)
        .and_then(|(app, font)| run(app, font))
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => ExitCode::from(failure.report()),
    }
}

/// Stops the popup from inside the daemon, which has no way to return a
/// status.
fn stop(failure: Failure) -> ! {
    std::process::exit(failure.report().into());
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

struct App {
    source: Source,
    tracker: Tracker,
    sides: Sides,
    /// cablegram-powerd's reports, watched for changes.
    report_dir: PathBuf,
    /// The cards on screen and where each is in its animation.
    stack: Stack,
    surfaces: EdgeSurfaces,
    /// Set at each message, for the frame drawn after it.
    now: Instant,
    refresh_pending: bool,
    /// Which tracker timer is current: a timer task can't be cancelled, so
    /// one set before the last step does nothing when it fires.
    tick: u64,
    started: Started,
}

/// The event sources outside Wayland.
#[derive(Debug, Clone, Copy)]
enum Watch {
    Udev,
    /// cablegram-powerd's report directory.
    Reports,
}

/// Which watches have started: each stream's first item comes once it
/// watches, so nothing plugged in after both have is missed.
#[derive(Default)]
struct Started {
    udev: bool,
    reports: bool,
}

impl Started {
    fn all(&self) -> bool {
        self.udev && self.reports
    }

    fn mark(&mut self, watch: Watch) {
        match watch {
            Watch::Udev => self.udev = true,
            Watch::Reports => self.reports = true,
        }
    }
}

/// Everything the popup checks before it shows anything: the compositor,
/// the GPU, the font, the hardware and the settings. Returns the app and
/// the cards' font.
fn prepare(settings: Settings) -> Result<(App, Font), Failure> {
    let connection = Connection::connect_to_env().map_err(|e| match e {
        // Loaded at run time (wayland-sys `dlopen`), so a missing library
        // shows here, not when the binary starts; a restart won't find it.
        ConnectError::NoWaylandLib => Failure::CannotRun(
            "cannot load libwayland-client: install it (Debian and Ubuntu: \
             libwayland-client0). On NixOS, run the packaged cablegram (`nix run`, or \
             the Home Manager module), or a cargo build inside `nix develop`"
                .into(),
        ),
        // The compositor may not be up yet, or `WAYLAND_DISPLAY` not yet set.
        ConnectError::NoCompositor | ConnectError::InvalidFd => {
            Failure::Stopped(format!("cannot reach the compositor: {e}"))
        }
    })?;
    let compositor = view::probe::probe(&connection, settings.blur).map_err(Failure::Stopped)?;
    // The probe's connection isn't the UI's: iced_exwlshell opens its own.
    drop(connection);
    if !compositor.layer_shell {
        return Err(Failure::CannotRun(
            "the compositor does not support the layer-shell protocol \
             (GNOME doesn't; Sway, Hyprland, niri and KDE do)"
                .into(),
        ));
    }
    let gpu = view::startup::gpu_adapter().map_err(Failure::CannotRun)?;
    eprintln!("cablegram: GPU adapter: {gpu}");
    let card_font = view::startup::card_font().map_err(Failure::CannotRun)?;
    let font = view::startup::load(&card_font).map_err(Failure::CannotRun)?;
    eprintln!(
        "cablegram: font: {} ({})",
        card_font.family,
        card_font.file.display()
    );

    let mut source = Source::new(&settings.sysfs_root, &settings.report_dir);
    // A reading's time is taken before it starts, here as in `refresh`.
    let read_at = Instant::now();
    let initial = source.observe();
    let firmware = source.firmware_positions();
    let sides = placement::resolve_sides(&firmware, &settings.sides).map_err(|e| match e {
        // Needs a side setting; a restart reads the same firmware.
        SideError::Unknown { .. } => Failure::CannotRun(e.to_string()),
        // The port may still appear, once the Type-C driver has loaded.
        SideError::NoSuchPort(_) => Failure::Stopped(e.to_string()),
    })?;
    let backdrop = match &compositor.blur {
        None => Backdrop::Plain,
        Some(Ok(())) => Backdrop::Blurred,
        Some(Err(blocker)) => {
            eprintln!("cablegram: drawing the cards without blur: {blocker}");
            Backdrop::Plain
        }
    };
    let style = Style::new(backdrop, settings.opacity, font);
    let app = App {
        source,
        tracker: Tracker::new(initial, read_at),
        sides,
        report_dir: settings.report_dir,
        stack: Stack::default(),
        surfaces: EdgeSurfaces::new(style, settings.monitors),
        now: Instant::now(),
        refresh_pending: false,
        tick: 0,
        started: Started::default(),
    };
    Ok((app, font))
}

#[to_exwlshell_message]
#[derive(Debug, Clone)]
enum Message {
    /// Something changed that a watch sees (`Err`: the watch failed).
    Changed(Watch, Result<(), WatchError>),
    /// Read the machine again (after `DEBOUNCE`).
    Refresh,
    /// The tracker's timer, by its number (`App::tick`).
    Tick(u64),
    /// A surface is drawing a frame.
    Frame(window::Id),
    Output(OutputChange),
    /// The compositor closed a surface.
    Closed(window::Id),
}

fn run(app: App, font: Font) -> Result<(), Failure> {
    let (shell_broadcast, shell_events) = iced_wayland_subscriber::shell::channel();
    // The daemon boots once; `Cell` hands it the app.
    let boot = Cell::new(Some(app));
    let subscribe_shell = shell_events.clone();
    // The cards take no input, so no clipboard worker.
    iced_exwlshell::disable_clipboard();
    iced_exwlshell::build_pattern::daemon(
        move || boot.take().expect("the daemon boots once"),
        "cablegram",
        App::update,
        App::view,
    )
    .style(|_, _| iced::theme::Style {
        background_color: Color::TRANSPARENT,
        text_color: Color::WHITE,
    })
    .subscription(move |app: &App| app.subscription(&subscribe_shell))
    .default_font(font)
    .wl_settings(ExWlSettings {
        // No surface until a card needs one.
        layer_settings: LayerShellSettings {
            start_mode: StartMode::Background,
            ..Default::default()
        },
        shell_broadcast,
        ..ExWlSettings::default()
    })
    .run()
    .map_err(|e| Failure::Stopped(format!("the UI stopped: {e}")))
}

impl App {
    fn subscription(&self, shell: &ShellReceiver) -> Subscription<Message> {
        let mut subscriptions = vec![
            Subscription::run(watch::uevents).map(|change| Message::Changed(Watch::Udev, change)),
            Subscription::run_with(self.report_dir.clone(), |dir| {
                watch::directory_changes(dir.clone())
            })
            .map(|change| Message::Changed(Watch::Reports, change)),
            shell.listen().filter_map(|event| match event {
                ShellEvent::OutputAdded(info) | ShellEvent::OutputUpdated(info) => {
                    Some(Message::Output(OutputChange::Added {
                        id: info.id,
                        name: info.name.clone(),
                    }))
                }
                ShellEvent::OutputRemoved(info) => {
                    Some(Message::Output(OutputChange::Removed { id: info.id }))
                }
                _ => None,
            }),
            window::close_events().map(Message::Closed),
        ];
        if self.stack.is_animating(self.now) {
            // `window::frames`, but with the window: each edge starts its
            // cards' slides at its own first frame.
            subscriptions.push(iced::event::listen_raw(|event, _, id| match event {
                iced::Event::Window(window::Event::RedrawRequested(_)) => Some(Message::Frame(id)),
                _ => None,
            }));
        }
        Subscription::batch(subscriptions)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        self.now = Instant::now();
        let mut tasks = Vec::new();
        match message {
            Message::Changed(_, Err(WatchError::Unwatchable(e))) => stop(Failure::CannotRun(e)),
            Message::Changed(_, Err(WatchError::Failed(e))) => stop(Failure::Stopped(e)),
            Message::Changed(watch, Ok(())) => {
                let was_ready = self.started.all();
                self.started.mark(watch);
                if !was_ready && self.started.all() {
                    eprintln!("cablegram: ready");
                }
                tasks.push(self.schedule_refresh());
            }
            Message::Refresh => {
                self.refresh_pending = false;
                let observation = self.source.observe();
                if let Some(port) = observation
                    .ports
                    .keys()
                    .find(|port| self.sides.side(port).is_none())
                {
                    // Sides are resolved once, at startup. Under the Home
                    // Manager service, the restart resolves them again with
                    // this port.
                    stop(Failure::Stopped(format!(
                        "{port} appeared after startup; exiting so a restart can place it"
                    )));
                }
                let effects = self.tracker.observe(observation, self.now);
                tasks.extend(self.apply(effects));
            }
            Message::Tick(tick) => {
                if tick == self.tick {
                    let effects = self.tracker.tick(self.now);
                    tasks.extend(self.apply(effects));
                }
            }
            Message::Frame(id) => {
                if let Some(side) = self.surfaces.side(id) {
                    for (id, card) in self.stack.start_slides(side, self.now) {
                        // One line per card shown, so the journal says what
                        // the user saw: logged as its slide starts.
                        eprintln!("{id}: {card}");
                    }
                }
            }
            Message::Output(change) => self.surfaces.output(change),
            Message::Closed(id) => self.surfaces.closed(id),
            _ => {}
        }
        self.stack.prune(self.now);
        for change in self.surfaces.sync(&self.stack) {
            tasks.push(match change {
                SurfaceChange::Open { id, settings } => {
                    Task::done(Message::NewLayerShell { settings, id })
                }
                SurfaceChange::Close(id) => window::close(id),
            });
        }
        Task::batch(tasks)
    }

    fn view(&self, id: window::Id) -> Element<'_, Message> {
        self.surfaces.view(id, &self.stack, self.now)
    }

    fn schedule_refresh(&mut self) -> Task<Message> {
        if std::mem::replace(&mut self.refresh_pending, true) {
            return Task::none();
        }
        Task::perform(tokio::time::sleep(DEBOUNCE), |()| Message::Refresh)
    }

    /// Draws the tracker's effects, and sets the timer for its next
    /// deadline.
    fn apply(&mut self, effects: Vec<Effect>) -> Option<Task<Message>> {
        for effect in effects {
            match effect {
                Effect::Show { id, card } => {
                    let side = self.sides.side(&id.port).expect(
                        "every port in a reading has a side: a refresh stops the popup otherwise",
                    );
                    if self.stack.show(&id, side, &card, self.now) == Shown::OnScreen {
                        // An update of a card on screen; a new card is
                        // logged when it appears (`Message::Frame`).
                        eprintln!("{id}: {card}");
                    }
                }
                Effect::Hide { id } => self.stack.hide(&id, self.now),
            }
        }
        self.tick += 1;
        let deadline = self.tracker.next_deadline(self.now)?;
        let tick = self.tick;
        let delay = deadline.saturating_duration_since(self.now);
        Some(Task::perform(tokio::time::sleep(delay), move |()| {
            Message::Tick(tick)
        }))
    }
}
