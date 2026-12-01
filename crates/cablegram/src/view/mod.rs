//! The cards on screen: on each chosen monitor, one layer-shell window per
//! screen edge, holding a column of cards stacked from the bottom. Windows
//! take no keyboard focus and let clicks through. `blur_probe` asks the
//! compositor whether it can blur behind them.

pub mod blur_probe;

use std::collections::BTreeMap;

use cablegram::model::backdrop::{Backdrop, FillOpacity};
use cablegram::model::card::{Card, LINE_CHARS, Tone};
use cablegram::model::observation::PortName;
use cablegram::model::placement::{Monitors, Side};
use gtk4::{self as gtk, prelude::*};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

/// Distance from the screen edge (CablePeek's `.padding(14)`).
const EDGE_MARGIN: i32 = 14;
/// Distance from the bottom of the screen: the ports sit on the base, below
/// the display (CablePeek's `dy` of 110 for a side port, `Overlay.frame`).
const BOTTOM_MARGIN: i32 = 110;
/// Slide-in time, and fade-out time (CablePeek: 0.3 s and 0.35 s).
const SLIDE_IN_MS: u32 = 300;
const FADE_OUT_MS: u32 = 350;

// Layout and colours: the spacing between marker and text (11) and the
// card padding (10 × 15) are CablePeek's `HStack(spacing: 11)` and
// `.padding(.horizontal, 15).padding(.vertical, 10)`, and the headline is
// its 15 pt. The 10 pt detail text (CablePeek: 11 pt), the stacking gap,
// the line gaps, the dark fill and the marker colours (Apple's system green
// and orange) are design choices. The fill's opacity comes from the model
// (`Backdrop::fill`).
const CARD_GAP: i32 = 8;
const MARKER_GAP: i32 = 11;

const CSS: &str = r#"
window.cablegram { background: transparent; }
.card {
  border: 1px solid alpha(white, 0.12);
  border-radius: 14px;
  padding: 10px 15px;
  color: white;
}
.headline { font-size: 15pt; font-weight: 600; font-feature-settings: "tnum"; }
.detail { font-size: 10pt; color: alpha(white, 0.68); }
.marker { min-width: 9px; min-height: 9px; border-radius: 5px; }
.tone-good .marker { background: #30d158; }
.tone-warning .marker { background: #ff9f0a; }
.tone-neutral .marker { background: alpha(white, 0.45); }
"#;

/// The card's fill at opacity `fill`, and for a blurred card the blur
/// behind it. CablePeek's cards are blurred too (`.ultraThinMaterial`, or
/// `.glassEffect` on macOS 26). The compositor picks the blur's strength; the
/// radius only has to reach GTK's threshold for asking it: a blur node of
/// radius 20 (`BACKGROUND_BLUR_THRESHOLD`, gsk/gskblurutils.c), which GTK
/// builds from `blur(10px)` (radius twice the CSS value,
/// gtk/gtkcssfiltervalue.c).
fn card_fill_css(backdrop: Backdrop, fill: FillOpacity) -> String {
    let blur = match backdrop {
        Backdrop::Plain => "",
        Backdrop::Blurred => " backdrop-filter: blur(10px);",
    };
    format!(".card {{ background: alpha(#1c1c1e, {fill});{blur} }}")
}

pub struct Overlay {
    monitors: Monitors,
    screens: Vec<Screen>,
    /// The cards on screen, so a monitor that appears shows them too.
    showing: BTreeMap<PortName, (Side, Card)>,
}

/// The cards on one monitor.
struct Screen {
    monitor: gtk::gdk::Monitor,
    edges: EdgeWindows,
    cards: BTreeMap<PortName, CardWidget>,
}

/// One window per screen edge.
struct EdgeWindows {
    left: EdgeWindow,
    right: EdgeWindow,
}

impl EdgeWindows {
    fn get(&self, side: Side) -> &EdgeWindow {
        match side {
            Side::Left => &self.left,
            Side::Right => &self.right,
        }
    }
}

struct EdgeWindow {
    window: gtk::Window,
    column: gtk::Box,
}

struct CardWidget {
    side: Side,
    revealer: gtk::Revealer,
    frame: gtk::Box,
    headline: gtk::Label,
    lines: gtk::Box,
}

impl Overlay {
    pub fn new(backdrop: Backdrop, fill: FillOpacity, monitors: Monitors) -> Self {
        let css = format!("{CSS}{}", card_fill_css(backdrop, fill));
        let provider = gtk::CssProvider::new();
        provider.load_from_string(&css);
        gtk::style_context_add_provider_for_display(
            &display(),
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let mut overlay = Overlay {
            monitors,
            screens: Vec::new(),
            showing: BTreeMap::new(),
        };
        overlay.sync_monitors();
        overlay
    }

    /// Matches the screens to the monitors connected now: a monitor that
    /// appeared gets its windows and the cards on screen; one that went
    /// away loses its windows. Called again whenever the monitors change.
    pub fn sync_monitors(&mut self) {
        let list = display().monitors();
        let connected: Vec<gtk::gdk::Monitor> = monitors_in(&list, 0..list.n_items()).collect();
        let chosen: Vec<gtk::gdk::Monitor> = connected
            .iter()
            .filter(|monitor| self.monitors.includes(monitor.connector().as_deref()))
            .cloned()
            .collect();
        self.screens.retain(|screen| {
            let connected = chosen.contains(&screen.monitor);
            if !connected {
                screen.close();
            }
            connected
        });
        for monitor in chosen {
            if self.screens.iter().any(|screen| screen.monitor == monitor) {
                continue;
            }
            let mut screen = Screen::new(monitor);
            for (port, (side, card)) in &self.showing {
                screen.show(port, *side, card);
            }
            self.screens.push(screen);
        }
        if self.screens.is_empty() {
            let names: Vec<String> = connected
                .iter()
                .map(|monitor| {
                    monitor
                        .connector()
                        .map_or("(no name yet)".into(), String::from)
                })
                .collect();
            eprintln!(
                "cablegram: no chosen monitor is connected (connected: {}); cards show once one is",
                names.join(", ")
            );
        }
    }

    /// Shows `card` for `port` on the `side` edge of every chosen monitor,
    /// or updates the one shown.
    pub fn show(&mut self, port: &PortName, side: Side, card: &Card) {
        self.showing.insert(port.clone(), (side, card.clone()));
        for screen in &mut self.screens {
            screen.show(port, side, card);
        }
    }

    pub fn hide(&mut self, port: &PortName) {
        self.showing.remove(port);
        for screen in &self.screens {
            screen.hide(port);
        }
    }
}

fn display() -> gtk::gdk::Display {
    gtk::gdk::Display::default().expect("GTK is initialised with a display")
}

/// The monitors at `positions` in GDK's monitor list.
fn monitors_in(
    list: &gtk::gio::ListModel,
    positions: std::ops::Range<u32>,
) -> impl Iterator<Item = gtk::gdk::Monitor> + '_ {
    positions.filter_map(|i| list.item(i).and_downcast::<gtk::gdk::Monitor>())
}

/// Calls `on_change` whenever a monitor is plugged in or out, and whenever
/// one learns its connector name: GDK lists a new monitor before its
/// `wl_output` sends the name (`gdk_wayland_display_add_output`,
/// gdk/wayland/gdkmonitor-wayland.c), and `--monitor` matches by name.
pub fn watch_monitors(on_change: impl Fn() + Clone + 'static) {
    let watch_name = {
        let on_change = on_change.clone();
        move |monitor: gtk::gdk::Monitor| {
            let on_change = on_change.clone();
            monitor.connect_connector_notify(move |_| on_change());
        }
    };
    let list = display().monitors();
    monitors_in(&list, 0..list.n_items()).for_each(&watch_name);
    list.connect_items_changed(move |list, position, _removed, added| {
        monitors_in(list, position..position + added).for_each(&watch_name);
        on_change();
    });
}

impl Screen {
    fn new(monitor: gtk::gdk::Monitor) -> Self {
        let edges = EdgeWindows {
            left: EdgeWindow::new(Side::Left, &monitor),
            right: EdgeWindow::new(Side::Right, &monitor),
        };
        Screen {
            monitor,
            edges,
            cards: BTreeMap::new(),
        }
    }

    fn close(&self) {
        self.edges.left.window.destroy();
        self.edges.right.window.destroy();
    }

    fn show(&mut self, port: &PortName, side: Side, card: &Card) {
        let edge = self.edges.get(side);
        if !self.cards.contains_key(port) {
            let widget = CardWidget::new(side);
            // Keep cards in port order: insert after the nearest earlier port
            // on the same edge.
            let previous = self
                .cards
                .range(..port.clone())
                .rev()
                .find(|(_, w)| w.side == side)
                .map(|(_, w)| w.revealer.clone());
            edge.column
                .insert_child_after(&widget.revealer, previous.as_ref());
            edge.hide_when_empty(&widget.revealer);
            self.cards.insert(port.clone(), widget);
        }
        // Map the window before revealing: a revealer that isn't mapped
        // jumps to its end state instead of animating.
        edge.window.set_visible(true);
        self.cards[port].update(card);
    }

    fn hide(&self, port: &PortName) {
        if let Some(widget) = self.cards.get(port) {
            widget
                .revealer
                .set_transition_type(gtk::RevealerTransitionType::Crossfade);
            widget.revealer.set_transition_duration(FADE_OUT_MS);
            widget.revealer.set_reveal_child(false);
        }
    }
}

impl EdgeWindow {
    fn new(side: Side, monitor: &gtk::gdk::Monitor) -> Self {
        let window = gtk::Window::new();
        window.add_css_class("cablegram");
        window.init_layer_shell();
        window.set_monitor(Some(monitor));
        window.set_namespace(Some("cablegram"));
        window.set_layer(Layer::Overlay);
        window.set_keyboard_mode(KeyboardMode::None);
        let edge = match side {
            Side::Left => Edge::Left,
            Side::Right => Edge::Right,
        };
        window.set_anchor(edge, true);
        window.set_anchor(Edge::Bottom, true);
        window.set_margin(edge, EDGE_MARGIN);
        window.set_margin(Edge::Bottom, BOTTOM_MARGIN);
        // Click-through: an empty input region once the surface exists.
        window.connect_realize(|window| {
            if let Some(surface) = window.surface() {
                surface.set_input_region(Some(&gtk::cairo::Region::create()));
            }
        });
        let column = gtk::Box::new(gtk::Orientation::Vertical, CARD_GAP);
        window.set_child(Some(&column));
        EdgeWindow { window, column }
    }

    /// Once `revealer`, a card in this window, has faded out: gives up its
    /// slot, so cards shown later sit at the bottom edge rather than above
    /// an invisible one (a hidden revealer keeps its size while visible),
    /// and hides the window if no other card is showing, so no empty
    /// surface lingers.
    /// The handler holds the window and column weakly: it lives in the
    /// revealer, inside them, and a strong reference would keep a closed
    /// monitor's windows alive.
    fn hide_when_empty(&self, revealer: &gtk::Revealer) {
        let window = self.window.downgrade();
        let column = self.column.downgrade();
        revealer.connect_child_revealed_notify(move |revealer| {
            if revealer.is_child_revealed() {
                return;
            }
            let (Some(window), Some(column)) = (window.upgrade(), column.upgrade()) else {
                return;
            };
            revealer.set_visible(false);
            let mut child = column.first_child();
            while let Some(widget) = child {
                // A card still fading out has `reveals_child` false but
                // `is_child_revealed` true until its fade ends.
                if widget
                    .downcast_ref::<gtk::Revealer>()
                    .is_some_and(|r| r.reveals_child() || r.is_child_revealed())
                {
                    return;
                }
                child = widget.next_sibling();
            }
            window.set_visible(false);
        });
    }
}

impl CardWidget {
    fn new(side: Side) -> Self {
        let headline = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["headline"])
            .build();
        let lines = gtk::Box::new(gtk::Orientation::Vertical, 1);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.append(&headline);
        text.append(&lines);
        let marker = gtk::Box::builder()
            .css_classes(["marker"])
            .valign(gtk::Align::Center)
            .build();
        let frame = gtk::Box::new(gtk::Orientation::Horizontal, MARKER_GAP);
        frame.append(&marker);
        frame.append(&text);
        let revealer = gtk::Revealer::builder().child(&frame).build();
        CardWidget {
            side,
            revealer,
            frame,
            headline,
            lines,
        }
    }

    fn update(&self, card: &Card) {
        self.headline.set_label(&card.headline);
        while let Some(old) = self.lines.first_child() {
            self.lines.remove(&old);
        }
        for line in &card.lines {
            // The card breaks lines between facts; wrapping here only splits
            // a single fact longer than a line, such as a long device name.
            let label = gtk::Label::builder()
                .label(line)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .max_width_chars(LINE_CHARS as i32)
                .css_classes(["detail"])
                .build();
            self.lines.append(&label);
        }
        let tone = match card.tone {
            Tone::Good => "tone-good",
            Tone::Warning => "tone-warning",
            Tone::Neutral => "tone-neutral",
        };
        self.frame.set_css_classes(&["card", tone]);
        if !self.revealer.reveals_child() {
            self.revealer.set_transition_type(match self.side {
                Side::Left => gtk::RevealerTransitionType::SlideRight,
                Side::Right => gtk::RevealerTransitionType::SlideLeft,
            });
            self.revealer.set_transition_duration(SLIDE_IN_MS);
            // Takes its slot back if it faded out before (`hide_when_empty`).
            self.revealer.set_visible(true);
            self.revealer.set_reveal_child(true);
        }
    }
}
