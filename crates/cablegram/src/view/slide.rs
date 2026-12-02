//! A card's slot in its edge's column: the card slides in from the screen
//! edge and back out, and once out its slot (the card plus the gap above
//! it) closes up, so the cards above move down smoothly. Wraps the card:
//! draws it shifted sideways by the slide and cut to its slot, and reports
//! its rounded rectangle, shifted and cut the same way, as `BlurRegions`. iced_exwlshell
//! collects those from the widget tree on every redraw and sends the
//! compositor the blur region when it changes (`surface_regions.rs`,
//! `window.rs` in iced_exwlshell 0.21.4), so the blur follows layout, slide
//! and close-up with no bookkeeping here.

use cablegram::model::placement::Side;
use cablegram::model::stack::Pose;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::advanced::{Clipboard, Shell};
use iced::{Element, Event, Length, Point, Rectangle, Size, Vector, mouse};
use iced_exwlshell::BlurRegions;
use iced_exwlshell::reexport::BlurRegion;

/// What every card on one edge surface shares.
#[derive(Debug, Clone, Copy)]
pub struct EdgeLayout {
    pub side: Side,
    /// Space above each card, part of its slot.
    pub gap: f32,
    /// The surface's width, for sliding in from the right edge.
    pub surface_width: f32,
    /// Corner radius of the blur region behind each card; `None`: no blur.
    pub blur_radius: Option<f32>,
}

pub struct Slide<'a, Message> {
    content: Element<'a, Message>,
    edge: EdgeLayout,
    pose: Pose,
}

impl<'a, Message> Slide<'a, Message> {
    /// `content` on `edge`, at `pose`.
    pub fn new(content: impl Into<Element<'a, Message>>, edge: EdgeLayout, pose: Pose) -> Self {
        Slide {
            content: content.into(),
            edge,
            pose,
        }
    }

    /// The card's layout, how far it is shifted, and where it may show:
    /// what both drawing it and its blur region follow.
    fn placement<'l>(&self, slot: Layout<'l>) -> (Layout<'l>, Vector, Rectangle) {
        let card = slot.children().next().expect("the card's layout");
        let shift = offset(&self.edge, card.bounds(), self.pose.slide);
        (card, shift, visible(&self.edge, slot.bounds()))
    }
}

/// Where a card on `edge` may show: its `slot`, across the surface. A card
/// whose slot is still opening is cut off at the slot's bottom, so it
/// doesn't draw over the card below.
fn visible(edge: &EdgeLayout, slot: Rectangle) -> Rectangle {
    Rectangle {
        x: 0.0,
        width: edge.surface_width,
        ..slot
    }
}

/// How far a card at `card` on `edge` is shifted when `slide` of the way
/// in: wholly past the surface's outer edge (which is the screen edge) at
/// 0, none at 1.
fn offset(edge: &EdgeLayout, card: Rectangle, slide: f32) -> Vector {
    let travel = match edge.side {
        Side::Left => -(card.x + card.width),
        Side::Right => edge.surface_width - card.x,
    };
    Vector::new(travel * (1.0 - slide), 0.0)
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for Slide<'_, Message> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let card = self
            .content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits);
        let size = card.size();
        let height = (self.edge.gap + size.height) * self.pose.slot;
        layout::Node::with_children(
            Size::new(size.width, height),
            vec![card.move_to(Point::new(0.0, self.edge.gap))],
        )
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use iced::advanced::Renderer as _;
        let (card, shift, visible) = self.placement(layout);
        renderer.with_layer(visible, |renderer| {
            renderer.with_translation(shift, |renderer| {
                self.content.as_widget().draw(
                    &tree.children[0],
                    renderer,
                    theme,
                    style,
                    card,
                    cursor,
                    viewport,
                );
            });
        });
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let (card, shift, visible) = self.placement(layout);
        if let Some(radius) = self.edge.blur_radius {
            let mut regions = BlurRegions(rounded_bands(card.bounds() + shift, radius, visible));
            operation.custom(None, card.bounds(), &mut regions);
        }
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], card, renderer, operation);
    }

    fn update(
        &mut self,
        _tree: &mut Tree,
        _event: &Event,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        _shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        // Cards take no input: the surface's input region is empty.
    }
}

impl<'a, Message: 'a> From<Slide<'a, Message>> for Element<'a, Message> {
    fn from(slide: Slide<'a, Message>) -> Self {
        Element::new(slide)
    }
}

/// `bounds` with corners of `radius` as one-pixel bands at the corners and
/// one rectangle between them (a `wl_region` is a set of rectangles),
/// clipped to `visible`.
fn rounded_bands(bounds: Rectangle, radius: f32, visible: Rectangle) -> Vec<BlurRegion> {
    let (x, y) = (bounds.x.round() as i32, bounds.y.round() as i32);
    let (w, h) = (bounds.width.round() as i32, bounds.height.round() as i32);
    let r = (radius.round() as i32).min(h / 2);
    let (clip_left, clip_top) = (visible.x.round() as i32, visible.y.round() as i32);
    let clip_right = (visible.x + visible.width).round() as i32;
    let clip_bottom = (visible.y + visible.height).round() as i32;
    let mut bands = Vec::new();
    let mut push = |bx: i32, by: i32, bw: i32, bh: i32| {
        let (left, right) = (bx.max(clip_left), (bx + bw).min(clip_right));
        let (top, bottom) = (by.max(clip_top), (by + bh).min(clip_bottom));
        if right > left && bottom > top {
            bands.push(BlurRegion {
                x: left,
                y: top,
                width: right - left,
                height: bottom - top,
            });
        }
    };
    for row in 0..r {
        // Distance from the corner circle's centre to this row's middle.
        let dy = r as f32 - row as f32 - 0.5;
        let inset = (r as f32 - (r as f32 * r as f32 - dy * dy).max(0.0).sqrt()).round() as i32;
        push(x + inset, y + row, w - 2 * inset, 1);
        push(x + inset, y + h - 1 - row, w - 2 * inset, 1);
    }
    push(x, y + r, w, h - 2 * r);
    bands
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(side: Side) -> EdgeLayout {
        EdgeLayout {
            side,
            gap: 8.0,
            surface_width: 300.0,
            blur_radius: Some(14.0),
        }
    }

    const CARD: Rectangle = Rectangle {
        x: 14.0,
        y: 100.0,
        width: 200.0,
        height: 60.0,
    };

    /// Where a card with a fully open slot on `side` may show.
    fn open(side: Side) -> Rectangle {
        let slot = Rectangle {
            y: CARD.y - 8.0,
            height: CARD.height + 8.0,
            ..CARD
        };
        visible(&edge(side), slot)
    }

    /// Rows covered by `bands`, each once.
    fn rows(bands: &[BlurRegion]) -> Vec<i32> {
        let mut rows: Vec<i32> = bands.iter().flat_map(|b| b.y..b.y + b.height).collect();
        rows.sort();
        rows
    }

    #[test]
    fn a_card_slides_past_its_screen_edge() {
        assert_eq!(offset(&edge(Side::Left), CARD, 1.0), Vector::new(0.0, 0.0));
        assert_eq!(
            offset(&edge(Side::Left), CARD, 0.0),
            Vector::new(-214.0, 0.0)
        );
        let right = Rectangle { x: 86.0, ..CARD };
        assert_eq!(
            offset(&edge(Side::Right), right, 0.0),
            Vector::new(214.0, 0.0)
        );
    }

    #[test]
    fn the_blur_region_covers_the_card_with_rounded_corners() {
        let bands = rounded_bands(CARD, 14.0, open(Side::Left));
        assert_eq!(rows(&bands), (100..160).collect::<Vec<_>>());
        let top = bands.iter().find(|b| b.y == 100).unwrap();
        assert!(top.x > 14 && top.x + top.width < 214, "{top:?}");
        assert!(bands.iter().any(|b| b.x == 14 && b.width == 200));
    }

    #[test]
    fn the_corner_radius_is_at_most_half_the_height() {
        let short = Rectangle {
            height: 10.0,
            ..CARD
        };
        let bands = rounded_bands(short, 14.0, open(Side::Left));
        assert_eq!(rows(&bands), (100..110).collect::<Vec<_>>());
    }

    #[test]
    fn the_blur_region_is_clipped_to_the_surface() {
        let half_out = CARD + offset(&edge(Side::Left), CARD, 0.5);
        let bands = rounded_bands(half_out, 14.0, open(Side::Left));
        assert!(bands.iter().all(|b| b.x >= 0 && b.x + b.width <= 107));
        assert!(bands.iter().any(|b| b.x == 0));
        let right = Rectangle { x: 86.0, ..CARD };
        let half_out = right + offset(&edge(Side::Right), right, 0.5);
        let bands = rounded_bands(half_out, 14.0, open(Side::Right));
        assert!(bands.iter().all(|b| b.x >= 193 && b.x + b.width <= 300));
        assert!(bands.iter().any(|b| b.x + b.width == 300));
        let gone = CARD + offset(&edge(Side::Left), CARD, 0.0);
        assert!(rounded_bands(gone, 14.0, open(Side::Left)).is_empty());
    }

    #[test]
    fn the_blur_region_is_cut_off_at_a_slot_still_opening() {
        let slot = Rectangle {
            y: 92.0,
            height: 30.0,
            ..CARD
        };
        let bands = rounded_bands(CARD, 14.0, visible(&edge(Side::Left), slot));
        assert_eq!(rows(&bands), (100..122).collect::<Vec<_>>());
    }
}
