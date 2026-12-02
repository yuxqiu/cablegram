//! The cards on screen and where each is in its animation: per screen edge,
//! one flat column in `CardId` order (by receptacle, its own card before
//! its devices' cards). Pure: time comes in as an argument.
//!
//! A card slides in from its screen edge, and its slot (the card and the gap
//! above it) opens with it, so the cards above make room as it comes. It
//! leaves by sliding back out; then its slot closes, so the cards above
//! glide down instead of jumping. The card stays opaque throughout, so the
//! blur behind it (a region that is blurred or not:
//! `ext-background-effect-v1` has no strength or opacity) always matches
//! what is drawn and moves with it. Cards hidden at the same moment (a
//! receptacle's cards when it is unplugged) leave together.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::model::card::Card;
use crate::model::placement::Side;
use crate::model::tracker::CardId;

/// Slide-in time (CablePeek: 0.3 s).
pub const SLIDE_IN: Duration = Duration::from_millis(300);
/// Slide-out time: the slide-in run backwards.
pub const SLIDE_OUT: Duration = SLIDE_IN;
/// Time for the cards above a card that left to close its slot: Material
/// 3's `md.sys.motion.duration.short3` (150 ms; material-web
/// `tokens/versions/v0_192/_md-sys-motion.scss`), its duration for small
/// utility transitions. Half the slide, so a whole exit takes 450 ms.
pub const CLOSE_UP: Duration = Duration::from_millis(150);

/// Where a card is in its animation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    /// 0 = past the screen edge, 1 = in place.
    pub slide: f32,
    /// How much of its slot (the card and the gap above it) is open: 0 =
    /// none, 1 = all.
    pub slot: f32,
}

impl Pose {
    const AWAY: Pose = Pose {
        slide: 0.0,
        slot: 0.0,
    };
}

#[derive(Debug, Clone, Copy)]
enum Phase {
    /// Shown, but no surface on its side has drawn a frame yet: the slide
    /// starts at the first such frame, so a surface that takes a while to
    /// come up (GPU set-up) still shows the whole slide. With several
    /// monitors, the first one's surface starts it for all.
    Waiting,
    /// Sliding in since `since`, from `from`: away for a new card, or
    /// where it was for one shown again while leaving.
    Entering { from: Pose, since: Instant },
    /// Sliding out since `since`, then closing its slot, from `from`.
    Leaving { from: Pose, since: Instant },
}

#[derive(Debug, Clone)]
struct Entry {
    side: Side,
    card: Card,
    phase: Phase,
}

impl Entry {
    fn pose(&self, now: Instant) -> Pose {
        match self.phase {
            Phase::Waiting => Pose::AWAY,
            Phase::Entering { from, since } => {
                let t = ease_out_cubic(fraction(now - since, SLIDE_IN));
                Pose {
                    slide: from.slide + (1.0 - from.slide) * t,
                    slot: from.slot + (1.0 - from.slot) * t,
                }
            }
            Phase::Leaving { from, since } => {
                let gone = now - since;
                let out = ease_in_cubic(fraction(gone, SLIDE_OUT));
                let closed = ease_in_out_cubic(fraction(gone.saturating_sub(SLIDE_OUT), CLOSE_UP));
                Pose {
                    slide: from.slide * (1.0 - out),
                    slot: from.slot * (1.0 - closed),
                }
            }
        }
    }
}

/// Whether a card `Stack::show` showed is on screen yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    /// New, or still waiting for its edge's first frame (`start_slides`).
    NotYetDrawn,
    OnScreen,
}

/// A card as drawn at one moment.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed<'a> {
    pub card: &'a Card,
    pub pose: Pose,
}

#[derive(Debug, Default)]
pub struct Stack {
    entries: BTreeMap<CardId, Entry>,
}

impl Stack {
    /// Shows `card` on `side` at `now`, or updates the one shown as `id`. A
    /// card sliding out slides back in from where it is.
    pub fn show(&mut self, id: &CardId, side: Side, card: &Card, now: Instant) -> Shown {
        let Some(entry) = self.entries.get_mut(id) else {
            self.entries.insert(
                id.clone(),
                Entry {
                    side,
                    card: card.clone(),
                    phase: Phase::Waiting,
                },
            );
            return Shown::NotYetDrawn;
        };
        entry.card = card.clone();
        match entry.phase {
            Phase::Waiting => Shown::NotYetDrawn,
            Phase::Entering { .. } => Shown::OnScreen,
            Phase::Leaving { .. } => {
                entry.phase = Phase::Entering {
                    from: entry.pose(now),
                    since: now,
                };
                Shown::OnScreen
            }
        }
    }

    /// Starts sliding card `id` out at `now`, if it is on screen and not
    /// already leaving. A card whose edge hasn't drawn it yet just goes.
    pub fn hide(&mut self, id: &CardId, now: Instant) {
        let Some(entry) = self.entries.get_mut(id) else {
            return;
        };
        match entry.phase {
            Phase::Waiting => {
                self.entries.remove(id);
            }
            Phase::Entering { .. } => {
                entry.phase = Phase::Leaving {
                    from: entry.pose(now),
                    since: now,
                };
            }
            Phase::Leaving { .. } => {}
        }
    }

    /// An edge on `side` drew a frame at `now`: its cards waiting for it
    /// start sliding in. Returns them.
    pub fn start_slides(&mut self, side: Side, now: Instant) -> Vec<(CardId, Card)> {
        let mut started = Vec::new();
        for (id, entry) in &mut self.entries {
            if entry.side == side && matches!(entry.phase, Phase::Waiting) {
                entry.phase = Phase::Entering {
                    from: Pose::AWAY,
                    since: now,
                };
                started.push((id.clone(), entry.card.clone()));
            }
        }
        started
    }

    /// Drops the cards that have left: slid out and their slots closed. An
    /// edge whose cards have all slid out has nothing left on screen to
    /// move, so they go at once, without the close-up.
    pub fn prune(&mut self, now: Instant) {
        let slid_out = |e: &Entry| match e.phase {
            Phase::Leaving { since, .. } => now - since >= SLIDE_OUT,
            Phase::Waiting | Phase::Entering { .. } => false,
        };
        let all_out = |side: Side| {
            self.entries
                .values()
                .filter(|e| e.side == side)
                .all(slid_out)
        };
        let (left, right) = (all_out(Side::Left), all_out(Side::Right));
        self.entries.retain(|_, e| match e.phase {
            Phase::Leaving { since, .. } => {
                let edge_out = match e.side {
                    Side::Left => left,
                    Side::Right => right,
                };
                !edge_out && now - since < SLIDE_OUT + CLOSE_UP
            }
            Phase::Waiting | Phase::Entering { .. } => true,
        });
    }

    /// The cards on `side`, top to bottom.
    pub fn edge(&self, side: Side, now: Instant) -> Vec<Placed<'_>> {
        self.entries
            .values()
            .filter(|e| e.side == side)
            .map(|e| Placed {
                card: &e.card,
                pose: e.pose(now),
            })
            .collect()
    }

    pub fn has_cards(&self, side: Side) -> bool {
        self.entries.values().any(|e| e.side == side)
    }

    /// Whether any card is waiting to slide in, sliding, or leaving at
    /// `now`.
    pub fn is_animating(&self, now: Instant) -> bool {
        self.entries.values().any(|e| match e.phase {
            Phase::Waiting | Phase::Leaving { .. } => true,
            Phase::Entering { since, .. } => now - since < SLIDE_IN,
        })
    }
}

fn fraction(elapsed: Duration, total: Duration) -> f32 {
    (elapsed.as_secs_f32() / total.as_secs_f32()).clamp(0.0, 1.0)
}

fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// `ease_out_cubic` run backwards: the slide-out mirrors the slide-in.
fn ease_in_cubic(t: f32) -> f32 {
    t.powi(3)
}

/// Starts and ends at rest, for cards that move while others stay.
fn ease_in_out_cubic(t: f32) -> f32 {
    if t < 0.5 {
        4.0 * t.powi(3)
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::card::Tone;
    use crate::model::observation::{PortName, Receptacle};
    use crate::model::tracker::CardAbout;

    fn card(text: &str) -> Card {
        Card {
            headline: text.into(),
            lines: vec![],
            tone: Tone::Good,
        }
    }

    fn port(name: &str) -> CardId {
        CardId {
            receptacle: Receptacle::TypeC(PortName(name.into())),
            about: CardAbout::Receptacle,
        }
    }

    fn order(stack: &Stack, side: Side, now: Instant) -> Vec<String> {
        stack
            .edge(side, now)
            .iter()
            .map(|p| p.card.headline.clone())
            .collect()
    }

    fn slides(stack: &Stack, side: Side, now: Instant) -> Vec<(f32, f32)> {
        stack
            .edge(side, now)
            .iter()
            .map(|p| (p.pose.slide, p.pose.slot))
            .collect()
    }

    #[test]
    fn the_slide_waits_for_the_edges_first_frame_and_opens_the_slot_with_it() {
        let t = Instant::now();
        let first_frame = t + Duration::from_millis(500);
        let mut stack = Stack::default();
        let shown =
            |stack: &mut Stack, text| stack.show(&port("port0"), Side::Left, &card(text), t);
        assert_eq!(shown(&mut stack, "a"), Shown::NotYetDrawn);
        // Updated before its edge drew: still not on screen.
        assert_eq!(shown(&mut stack, "a"), Shown::NotYetDrawn);
        assert_eq!(slides(&stack, Side::Left, first_frame), [(0.0, 0.0)]);
        assert!(stack.is_animating(first_frame));
        let started = stack.start_slides(Side::Left, first_frame);
        assert_eq!(started.len(), 1);
        assert!(stack.start_slides(Side::Left, first_frame).is_empty());
        assert_eq!(shown(&mut stack, "a, updated"), Shown::OnScreen);
        let (slide, slot) = slides(&stack, Side::Left, first_frame + SLIDE_IN / 2)[0];
        assert!(slide > 0.5 && slide == slot, "{slide} {slot}");
        assert_eq!(
            slides(&stack, Side::Left, first_frame + SLIDE_IN),
            [(1.0, 1.0)]
        );
        assert!(!stack.is_animating(first_frame + SLIDE_IN));
    }

    #[test]
    fn an_edges_first_frame_starts_only_its_own_cards() {
        let t = Instant::now();
        let mut stack = Stack::default();
        stack.show(&port("port0"), Side::Left, &card("a"), t);
        stack.show(&port("port1"), Side::Right, &card("b"), t);
        let started = stack.start_slides(Side::Left, t);
        assert_eq!(started.len(), 1);
        assert_eq!(started[0].0, port("port0"));
        assert_eq!(slides(&stack, Side::Right, t + SLIDE_IN), [(0.0, 0.0)]);
    }

    #[test]
    fn a_hidden_card_slides_out_then_its_slot_closes_while_another_stays() {
        let t = Instant::now();
        let mut stack = Stack::default();
        stack.show(&port("port0"), Side::Left, &card("a"), t);
        stack.show(&port("port1"), Side::Left, &card("b"), t);
        stack.start_slides(Side::Left, t);
        let leave = t + Duration::from_secs(1);
        stack.hide(&port("port0"), leave);
        // Half-way out by time is 1/8 of the way by distance (ease-in).
        assert_eq!(
            slides(&stack, Side::Left, leave + SLIDE_OUT / 2),
            [(0.875, 1.0), (1.0, 1.0)]
        );
        assert_eq!(
            slides(&stack, Side::Left, leave + SLIDE_OUT + CLOSE_UP / 2),
            [(0.0, 0.5), (1.0, 1.0)]
        );
        stack.prune(leave + SLIDE_OUT + CLOSE_UP - Duration::from_millis(1));
        assert_eq!(order(&stack, Side::Left, leave), ["a", "b"]);
        stack.prune(leave + SLIDE_OUT + CLOSE_UP);
        assert_eq!(order(&stack, Side::Left, leave), ["b"]);
        assert!(!stack.is_animating(leave + SLIDE_OUT + CLOSE_UP));
    }

    #[test]
    fn the_last_card_on_an_edge_goes_once_it_is_out() {
        let t = Instant::now();
        let mut stack = Stack::default();
        stack.show(&port("port0"), Side::Left, &card("a"), t);
        stack.show(&port("port1"), Side::Right, &card("b"), t);
        stack.start_slides(Side::Left, t);
        stack.hide(&port("port0"), t + SLIDE_IN);
        stack.prune(t + SLIDE_IN + SLIDE_OUT);
        assert!(!stack.has_cards(Side::Left));
        assert!(stack.has_cards(Side::Right));
    }

    #[test]
    fn a_slot_closing_finishes_when_the_card_below_starts_leaving() {
        let t = Instant::now();
        let mut stack = Stack::default();
        stack.show(&port("port0"), Side::Left, &card("a"), t);
        stack.show(&port("port1"), Side::Left, &card("b"), t);
        stack.start_slides(Side::Left, t);
        let leave = t + Duration::from_secs(1);
        stack.hide(&port("port0"), leave);
        let closing = leave + SLIDE_OUT + CLOSE_UP / 2;
        stack.hide(&port("port1"), closing);
        stack.prune(closing);
        assert_eq!(
            slides(&stack, Side::Left, closing),
            [(0.0, 0.5), (1.0, 1.0)]
        );
    }

    #[test]
    fn cards_hidden_together_leave_together() {
        let t = Instant::now();
        let mut stack = Stack::default();
        for name in ["port0", "port1", "port2"] {
            stack.show(&port(name), Side::Left, &card(name), t);
        }
        stack.start_slides(Side::Left, t);
        let unplug = t + Duration::from_secs(1);
        stack.hide(&port("port0"), unplug);
        stack.hide(&port("port1"), unplug);
        let mid = slides(&stack, Side::Left, unplug + SLIDE_OUT / 2);
        assert_eq!(mid[0], mid[1]);
        assert_eq!(mid[2], (1.0, 1.0));
        stack.prune(unplug + SLIDE_OUT + CLOSE_UP);
        assert_eq!(order(&stack, Side::Left, unplug), ["port2"]);
    }

    #[test]
    fn a_card_shown_again_while_leaving_stays() {
        let t = Instant::now();
        let mut stack = Stack::default();
        stack.show(&port("port0"), Side::Left, &card("a"), t);
        stack.start_slides(Side::Left, t);
        stack.hide(&port("port0"), t + SLIDE_IN);
        stack.show(&port("port0"), Side::Left, &card("a again"), t + SLIDE_IN);
        stack.prune(t + SLIDE_IN + SLIDE_OUT * 2);
        let shown = stack.edge(Side::Left, t + SLIDE_IN * 4);
        assert_eq!(shown.len(), 1);
        assert_eq!(
            shown[0].pose,
            Pose {
                slide: 1.0,
                slot: 1.0
            }
        );
        assert_eq!(shown[0].card.headline, "a again");
    }

    #[test]
    fn a_card_hidden_before_its_edge_drew_never_shows() {
        let t = Instant::now();
        let mut stack = Stack::default();
        stack.show(&port("port0"), Side::Left, &card("a"), t);
        stack.hide(&port("port0"), t);
        assert!(stack.start_slides(Side::Left, t).is_empty());
        assert!(!stack.has_cards(Side::Left));
    }

    #[test]
    fn a_card_shown_again_half_out_slides_back_from_where_it_is() {
        let t = Instant::now();
        let mut stack = Stack::default();
        stack.show(&port("port0"), Side::Left, &card("a"), t);
        stack.start_slides(Side::Left, t);
        let leave = t + SLIDE_IN;
        stack.hide(&port("port0"), leave);
        let back = leave + SLIDE_OUT / 2;
        let (away, _) = slides(&stack, Side::Left, back)[0];
        stack.show(&port("port0"), Side::Left, &card("a"), back);
        assert_eq!(slides(&stack, Side::Left, back), [(away, 1.0)]);
        let (slide, _) = slides(&stack, Side::Left, back + SLIDE_IN / 2)[0];
        assert!(slide > away && slide < 1.0, "{away} {slide}");
        assert_eq!(slides(&stack, Side::Left, back + SLIDE_IN), [(1.0, 1.0)]);
    }

    #[test]
    fn hiding_twice_keeps_the_first_start() {
        let t = Instant::now();
        let mut stack = Stack::default();
        stack.show(&port("port0"), Side::Left, &card("a"), t);
        stack.show(&port("port1"), Side::Left, &card("b"), t);
        stack.start_slides(Side::Left, t);
        stack.hide(&port("port0"), t + SLIDE_IN);
        stack.hide(&port("port0"), t + SLIDE_IN * 2);
        stack.prune(t + SLIDE_IN + SLIDE_OUT + CLOSE_UP);
        assert_eq!(order(&stack, Side::Left, t), ["b"]);
    }
}
