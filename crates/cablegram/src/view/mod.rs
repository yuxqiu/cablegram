//! The cards on screen, drawn with iced on iced_exwlshell: on each chosen
//! monitor, one layer-shell surface per screen edge that has cards, drawing
//! the edge's column from `model::stack`. A surface sits at its screen edge,
//! full height, on the overlay layer, takes no keyboard focus and lets
//! clicks through (an empty input region). It opens when its edge gets a
//! card and closes once the edge's last card has slid out.
//!
//! `probe` asks the compositor for layer-shell and blur, `startup` checks for
//! a GPU adapter and finds the font, and `slide` is the widget that moves a
//! card and reports the blur region behind it.

pub mod probe;
pub mod slide;
pub mod startup;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use cablegram::model::backdrop::{Backdrop, FillOpacity};
use cablegram::model::card::{LINE_CHARS, Tone};
use cablegram::model::placement::{Monitors, Side};
use cablegram::model::stack::{Placed, Stack};
use iced::widget::{Space, column, container, row, text};
use iced::{Border, Color, Element, Font, Length, Pixels, Size, font, window};
use iced_exwlshell::reexport::{
    Anchor, BlurOption, KeyboardInteractivity, Layer, LayerSize, Margin, NewLayerShellSettings,
    OutputOption,
};
use iced_graphics::core::text::{Alignment, LineHeight, Paragraph as _, Shaping, Text, Wrapping};

use slide::{EdgeLayout, Slide};

/// Distance from the screen edge to the cards (CablePeek's `.padding(14)`).
/// Padding inside the surface, which sits at the screen edge, so a card
/// slides fully off-screen.
const EDGE_MARGIN: f32 = 14.0;
/// Distance from the bottom of the screen: the ports sit on the base, below
/// the display (CablePeek's `dy` of 110 for a side port, `Overlay.frame`).
const BOTTOM_MARGIN: i32 = 110;

// Layout and colours: the spacing between marker and text (11) and the card
// padding (10 × 15) are CablePeek's `HStack(spacing: 11)` and
// `.padding(.horizontal, 15).padding(.vertical, 10)`, the corner radius its
// 14, and the headline its 15 pt. The 10 pt detail text (CablePeek: 11 pt),
// the stacking gap, the line gaps, the dark fill and the marker colours
// (Apple's system green and orange) are design choices. Point sizes become
// pixels at 96 dpi (1 pt = 4/3 px), CSS's reference pixel. The fill's
// opacity comes from the model (`Backdrop::fill`).
const CARD_GAP: f32 = 8.0;
const MARKER_GAP: f32 = 11.0;
const MARKER: f32 = 9.0;
const PADDING_X: f32 = 15.0;
const PADDING_Y: f32 = 10.0;
const BORDER: f32 = 1.0;
const RADIUS: f32 = 14.0;
const HEADLINE_PX: f32 = 15.0 * 4.0 / 3.0;
const DETAIL_PX: f32 = 10.0 * 4.0 / 3.0;
const FILL: Color = Color::from_rgb8(0x1c, 0x1c, 0x1e);
const GOOD: Color = Color::from_rgb8(0x30, 0xd1, 0x58);
const WARNING: Color = Color::from_rgb8(0xff, 0x9f, 0x0a);

/// How the cards look, fixed at startup.
pub struct Style {
    backdrop: Backdrop,
    fill: FillOpacity,
    font: Font,
    /// The width of a line of `LINE_CHARS` detail characters in `font`.
    line_width: f32,
}

impl Style {
    /// Cards over `backdrop`, with the user's `opacity` if chosen
    /// (`Backdrop::fill`), in `font`.
    pub fn new(backdrop: Backdrop, opacity: Option<FillOpacity>, font: Font) -> Self {
        let line_width = text_width(font, DETAIL_PX, LINE_CHARS);
        Style {
            backdrop,
            fill: backdrop.fill(opacity),
            font,
            line_width,
        }
    }

    /// The widest a card gets: its text, marker, padding and border.
    fn card_width(&self) -> f32 {
        2.0 * (PADDING_X + BORDER) + MARKER + MARKER_GAP + self.line_width
    }

    /// An edge surface's width: the margin and the widest card.
    fn surface_width(&self) -> u32 {
        (EDGE_MARGIN + self.card_width()).ceil() as u32
    }
}

/// The width `chars` characters of text take on average in `font` at
/// `size`: the width of a sample of letters and digits, measured with
/// iced's own text stack, per character. A line of `chars` characters then
/// fits about as much text in any font.
fn text_width(font: Font, size: f32, chars: usize) -> f32 {
    const SAMPLE: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let paragraph = iced_graphics::text::Paragraph::with_text(Text {
        content: SAMPLE,
        bounds: Size::INFINITE,
        size: Pixels(size),
        line_height: LineHeight::default(),
        font,
        align_x: Alignment::Default,
        align_y: iced::alignment::Vertical::Top,
        shaping: Shaping::Advanced,
        wrapping: Wrapping::None,
    });
    paragraph.min_width() / SAMPLE.chars().count() as f32 * chars as f32
}

/// A monitor as the compositor announced it, by its `wl_registry` name.
#[derive(Debug, Clone)]
pub enum OutputChange {
    /// Connected, or learnt its connector name.
    Added {
        id: u32,
        name: Option<String>,
    },
    Removed {
        id: u32,
    },
}

/// A surface to open or close, for the controller to turn into iced tasks.
pub enum SurfaceChange {
    Open {
        id: window::Id,
        settings: NewLayerShellSettings,
    },
    Close(window::Id),
}

struct EdgeSurface {
    id: window::Id,
    output: u32,
    side: Side,
}

/// The connected monitors, and the surfaces open on their edges.
pub struct EdgeSurfaces {
    style: Style,
    monitors: Monitors,
    /// Connected outputs, with their connector names once known.
    outputs: BTreeMap<u32, Option<String>>,
    surfaces: Vec<EdgeSurface>,
}

impl EdgeSurfaces {
    pub fn new(style: Style, monitors: Monitors) -> Self {
        EdgeSurfaces {
            style,
            monitors,
            outputs: BTreeMap::new(),
            surfaces: Vec::new(),
        }
    }

    pub fn output(&mut self, change: OutputChange) {
        match change {
            OutputChange::Added { id, name } => {
                self.outputs.insert(id, name);
            }
            OutputChange::Removed { id } => {
                self.outputs.remove(&id);
            }
        }
        let mut connected = self.outputs.values().map(Option::as_deref);
        if !self.outputs.is_empty() && !connected.any(|name| self.monitors.includes(name)) {
            let names: Vec<&str> = self
                .outputs
                .values()
                .map(|n| n.as_deref().unwrap_or("(no name yet)"))
                .collect();
            eprintln!(
                "cablegram: no chosen monitor is connected (connected: {}); cards show once one is",
                names.join(", ")
            );
        }
    }

    /// The compositor closed surface `id`: its output went away, or the
    /// compositor won't show the cards there. Its output gets no surface
    /// until the compositor announces it again. (Reopening at once could
    /// race the output's removal, which arrives on another stream, and
    /// open the surface wherever the compositor chooses.)
    pub fn closed(&mut self, id: window::Id) {
        if let Some(closed) = self.surfaces.iter().find(|s| s.id == id) {
            self.outputs.remove(&closed.output);
        }
        self.surfaces.retain(|s| s.id != id);
    }

    /// The screen edge surface `id` is on, if it is one of ours.
    pub fn side(&self, id: window::Id) -> Option<Side> {
        self.surfaces.iter().find(|s| s.id == id).map(|s| s.side)
    }

    /// Opens a surface for each edge that needs one, on each chosen
    /// monitor each side that has cards, and closes the others.
    pub fn sync(&mut self, stack: &Stack) -> Vec<SurfaceChange> {
        let sides: Vec<Side> = [Side::Left, Side::Right]
            .into_iter()
            .filter(|&side| stack.has_cards(side))
            .collect();
        let mut wanted: BTreeSet<(u32, Side)> = self
            .outputs
            .iter()
            .filter(|(_, name)| self.monitors.includes(name.as_deref()))
            .flat_map(|(&output, _)| sides.iter().map(move |&side| (output, side)))
            .collect();
        let mut changes = Vec::new();
        self.surfaces.retain(|s| {
            let keep = wanted.remove(&(s.output, s.side));
            if !keep {
                changes.push(SurfaceChange::Close(s.id));
            }
            keep
        });
        for (output, side) in wanted {
            let id = window::Id::unique();
            self.surfaces.push(EdgeSurface { id, output, side });
            changes.push(SurfaceChange::Open {
                id,
                settings: self.surface_settings(output, side),
            });
        }
        changes
    }

    fn surface_settings(&self, output: u32, side: Side) -> NewLayerShellSettings {
        let edge = match side {
            Side::Left => Anchor::Left,
            Side::Right => Anchor::Right,
        };
        NewLayerShellSettings {
            // Full height, so cards stack and move inside one surface whose
            // size never changes.
            size: LayerSize::fill_height(self.style.surface_width()),
            layer: Layer::Overlay,
            anchor: edge | Anchor::Top | Anchor::Bottom,
            exclusive_zone: None,
            margin: Some(Margin {
                top: 0,
                right: 0,
                bottom: BOTTOM_MARGIN,
                left: 0,
            }),
            keyboard_interactivity: KeyboardInteractivity::None,
            output_option: OutputOption::GlobalName(output),
            // Click-through: an empty input region.
            events_transparent: true,
            namespace: Some("cablegram".into()),
            // The cards report their own regions (`Slide`).
            blur_option: BlurOption::None,
        }
    }

    /// Surface `id`: its edge's cards in `stack` at `now`.
    pub fn view<'a, M: 'a>(
        &'a self,
        id: window::Id,
        stack: &'a Stack,
        now: Instant,
    ) -> Element<'a, M> {
        let Some(side) = self.side(id) else {
            return Space::new().into();
        };
        let style = &self.style;
        let edge = EdgeLayout {
            side,
            gap: CARD_GAP,
            surface_width: style.surface_width() as f32,
            blur_radius: matches!(style.backdrop, Backdrop::Blurred).then_some(RADIUS),
        };
        let cards = stack
            .edge(side, now)
            .into_iter()
            .map(|placed| Slide::new(card_view(&placed, style), edge, placed.pose).into());
        let (align, padding) = match side {
            Side::Left => (
                iced::alignment::Horizontal::Left,
                iced::Padding {
                    left: EDGE_MARGIN,
                    ..iced::Padding::ZERO
                },
            ),
            Side::Right => (
                iced::alignment::Horizontal::Right,
                iced::Padding {
                    right: EDGE_MARGIN,
                    ..iced::Padding::ZERO
                },
            ),
        };
        // No spacing: the gap above each card is in its slot (`Slide`), so
        // it closes with the slot.
        container(column(cards).align_x(align))
            .padding(padding)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(align)
            .align_y(iced::alignment::Vertical::Bottom)
            .into()
    }
}

fn card_view<'a, M: 'a>(placed: &Placed<'a>, style: &Style) -> Element<'a, M> {
    let white = |a: f32| Color { a, ..Color::WHITE };
    let marker_color = match placed.card.tone {
        Tone::Good => GOOD,
        Tone::Warning => WARNING,
        Tone::Neutral => white(0.45),
    };
    let marker = container(Space::new())
        .width(MARKER)
        .height(MARKER)
        .style(move |_| container::Style {
            background: Some(marker_color.into()),
            border: Border {
                radius: (MARKER / 2.0).into(),
                ..Border::default()
            },
            ..container::Style::default()
        });
    let headline = text(placed.card.headline.as_str())
        .size(HEADLINE_PX)
        .font(Font {
            weight: font::Weight::Semibold,
            ..style.font
        })
        .color(white(1.0));
    // The card breaks lines between facts; wrapping here only splits a single
    // fact longer than a line, such as a long device name.
    let lines = column(placed.card.lines.iter().map(|line| {
        text(line.as_str())
            .size(DETAIL_PX)
            .font(style.font)
            .wrapping(text::Wrapping::WordOrGlyph)
            .color(white(0.68))
            .into()
    }))
    .spacing(1);
    let fill = Color {
        a: style.fill.value(),
        ..FILL
    };
    container(
        row![
            marker,
            container(column![headline, lines].spacing(2)).max_width(style.line_width)
        ]
        .spacing(MARKER_GAP)
        .align_y(iced::Alignment::Center),
    )
    .padding([PADDING_Y, PADDING_X])
    .style(move |_| container::Style {
        background: Some(fill.into()),
        border: Border {
            radius: RADIUS.into(),
            width: BORDER,
            color: white(0.12),
        },
        ..container::Style::default()
    })
    .into()
}
