//! The cards on screen: on each chosen monitor, one layer-shell window per
//! screen edge, holding a column of cards stacked from the bottom, in
//! `CardId` order. Windows take no keyboard focus and let clicks through.
//! `blur_probe` asks the compositor whether it can blur behind them.
//!
//! Each card sits in a slot that opens as the card slides in and closes
//! after it has faded out, so the cards above glide to their new place
//! instead of jumping.

pub mod blur_probe;

use std::collections::BTreeMap;

use cablegram::model::backdrop::{Backdrop, FillOpacity};
use cablegram::model::card::{Card, LINE_CHARS, Tone};
use cablegram::model::placement::{Monitors, Side};
use cablegram::model::tracker::CardId;
use gtk4::{self as gtk, prelude::*};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

/// Distance from the screen edge (CablePeek's `.padding(14)`).
const EDGE_MARGIN: i32 = 14;
/// Distance from the bottom of the screen: the ports sit on the base, below
/// the display (CablePeek's `dy` of 110 for a side port, `Overlay.frame`).
const BOTTOM_MARGIN: i32 = 110;
/// Slide-in time, and fade-out time (CablePeek: 0.3 s and 0.35 s). A card's
/// slot opens and closes in the slide-in time too.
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
    showing: BTreeMap<CardId, (Side, Card)>,
}

/// The cards on one monitor.
struct Screen {
    monitor: gtk::gdk::Monitor,
    edges: EdgeWindows,
    cards: BTreeMap<CardId, CardWidget>,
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
    /// The card's place in the column, the gap above it included: open
    /// while the card shows, closed (no height) once it has faded out.
    slot: gtk::Revealer,
    /// Slides the card in from the edge, and fades it out.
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

    /// Shows card `id` on the `side` edge of every chosen monitor, or
    /// updates the one shown.
    pub fn show(&mut self, id: &CardId, side: Side, card: &Card) {
        self.showing.insert(id.clone(), (side, card.clone()));
        for screen in &mut self.screens {
            screen.show(id, side, card);
        }
    }

    pub fn hide(&mut self, id: &CardId) {
        self.showing.remove(id);
        for screen in &self.screens {
            screen.hide(id);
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

    fn show(&mut self, id: &CardId, side: Side, card: &Card) {
        let edge = self.edges.get(side);
        if !self.cards.contains_key(id) {
            let widget = CardWidget::new(side);
            // Keep cards in id order: insert after the nearest earlier card
            // on the same edge.
            let previous = self
                .cards
                .range(..id.clone())
                .rev()
                .find(|(_, w)| w.side == side)
                .map(|(_, w)| w.slot.clone());
            edge.column
                .insert_child_after(&widget.slot, previous.as_ref());
            edge.hide_when_empty(&widget.slot);
            self.cards.insert(id.clone(), widget);
        }
        // Map the window before revealing: a revealer that isn't mapped
        // jumps to its end state instead of animating.
        edge.window.set_visible(true);
        self.cards[id].update(card);
    }

    fn hide(&self, id: &CardId) {
        if let Some(widget) = self.cards.get(id) {
            // Only a mapped card has something to fade. One that isn't keeps
            // its slide, which asks for no width at rest however its slot
            // ends up closed.
            if widget.revealer.is_mapped() {
                set_fade_out(&widget.revealer);
            }
            widget.revealer.set_reveal_child(false);
            // A card whose slot hasn't mapped it yet has nothing to fade, so
            // no fade ends to close the slot; without this the map handler
            // would still show it.
            close_slot_if_faded(&widget.slot, &widget.revealer);
        }
    }
}

/// Makes the card's next reveal a slide in from `side`'s edge. At rest
/// (hidden) a slide asks for no width, so a closed slot doesn't widen the
/// column.
fn set_slide_in(revealer: &gtk::Revealer, side: Side) {
    revealer.set_transition_type(match side {
        Side::Left => gtk::RevealerTransitionType::SlideRight,
        Side::Right => gtk::RevealerTransitionType::SlideLeft,
    });
    revealer.set_transition_duration(SLIDE_IN_MS);
}

/// Makes the card's next hide a fade.
fn set_fade_out(revealer: &gtk::Revealer) {
    revealer.set_transition_type(gtk::RevealerTransitionType::Crossfade);
    revealer.set_transition_duration(FADE_OUT_MS);
}

/// Starts the card's slide-in if its slot is open and the card is mapped.
/// A closed slot keeps the card unmapped, and a revealer that isn't mapped
/// jumps to its end state instead of animating
/// (`gtk_revealer_start_animation`, gtk/gtkrevealer.c), so this runs both
/// when the card is shown and when its opening slot maps it.
fn reveal_if_open(slot: &gtk::Revealer, revealer: &gtk::Revealer) {
    if slot.reveals_child() && revealer.is_mapped() {
        revealer.set_reveal_child(true);
    }
}

/// Whether a revealer is hidden and done animating. While it animates it
/// reports the opposite of its target as revealed
/// (`gtk_revealer_get_child_revealed`, gtk/gtkrevealer.c), so a closing one
/// still counts as revealed and an opening one already reveals its child.
fn is_closed(revealer: &gtk::Revealer) -> bool {
    !revealer.reveals_child() && !revealer.is_child_revealed()
}

/// Closes the card's slot once the card is hidden and has finished fading.
fn close_slot_if_faded(slot: &gtk::Revealer, revealer: &gtk::Revealer) {
    if is_closed(revealer) {
        slot.set_reveal_child(false);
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
        // No spacing: the gap above each card is inside its slot, so it
        // closes with the slot. Packed into the bottom corner at the screen
        // edge, at its own size: a mapped window keeps its size when its
        // content shrinks, so the cards stay at the bottom edge when a slot
        // below them closes, and aren't stretched to the width of a wider
        // card that has gone.
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::End)
            .halign(match side {
                Side::Left => gtk::Align::Start,
                Side::Right => gtk::Align::End,
            })
            .build();
        window.set_child(Some(&column));
        EdgeWindow { window, column }
    }

    /// Once `slot`, a card's slot in this window, has closed: hides the
    /// window if no other slot is open or closing, so no empty surface
    /// lingers.
    /// The handler holds the window and column weakly: it lives in the slot,
    /// inside them, and a strong reference would keep a closed monitor's
    /// windows alive.
    fn hide_when_empty(&self, slot: &gtk::Revealer) {
        let window = self.window.downgrade();
        let column = self.column.downgrade();
        slot.connect_child_revealed_notify(move |slot| {
            if !is_closed(slot) {
                return;
            }
            let (Some(window), Some(column)) = (window.upgrade(), column.upgrade()) else {
                return;
            };
            let mut child = column.first_child();
            while let Some(widget) = child {
                if widget
                    .downcast_ref::<gtk::Revealer>()
                    .is_some_and(|r| !is_closed(r))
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
        let revealer = gtk::Revealer::builder()
            .child(&frame)
            .margin_top(CARD_GAP)
            .build();
        set_slide_in(&revealer, side);
        let slot = gtk::Revealer::builder()
            .child(&revealer)
            .transition_type(gtk::RevealerTransitionType::SlideUp)
            .transition_duration(SLIDE_IN_MS)
            .build();
        // The handlers in the card hold the slot weakly: they live inside
        // it. An opening slot maps the card: slide it in. A faded card
        // closes its slot, so the cards above it glide down.
        let held = slot.downgrade();
        revealer.connect_map(move |revealer| {
            if let Some(slot) = held.upgrade() {
                reveal_if_open(&slot, revealer);
            }
        });
        let held = slot.downgrade();
        revealer.connect_child_revealed_notify(move |revealer| {
            if let Some(slot) = held.upgrade() {
                close_slot_if_faded(&slot, revealer);
            }
        });
        // A closed slot gives its card back the slide, which at rest asks
        // for no width: the fade's crossfade would keep asking for the
        // card's full width and stretch the cards shown on this edge later.
        // Done once the slot is closed, so the cards above don't change
        // width while they glide.
        // The slot holds its own card, so this handler can too.
        let card = revealer.clone();
        slot.connect_child_revealed_notify(move |slot| {
            if is_closed(slot) {
                set_slide_in(&card, side);
            }
        });
        CardWidget {
            side,
            slot,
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
            set_slide_in(&self.revealer, self.side);
            // Opens its slot, or reopens a closing or closed one. If the
            // card is still mapped (it faded, or its slot is closing), it
            // slides in now; otherwise its map handler starts it.
            self.slot.set_reveal_child(true);
            reveal_if_open(&self.slot, &self.revealer);
        }
    }
}
