//! Whether the cards can blur what is behind them, and how opaque their
//! fill is.
//!
//! The view asks the compositor to blur behind each card through the
//! `ext-background-effect-v1` protocol, with a blur region shaped like the
//! card. A compositor may not offer the protocol, or offer it without blur,
//! so cablegram checks first and draws plain cards otherwise.

use std::fmt;
use std::str::FromStr;

use serde::Deserialize;

/// What is behind the cards' fill.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Backdrop {
    /// Whatever is on screen, as it is.
    Plain,
    /// The compositor's blur of what is behind the card.
    Blurred,
}

/// The opacity of a card's fill, from 0 (clear) to 1 (opaque).
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(try_from = "f32")]
pub struct FillOpacity(f32);

impl Backdrop {
    /// How opaque the card's fill is over this backdrop: the user's
    /// `chosen` opacity if any, else this backdrop's default.
    pub fn fill(self, chosen: Option<FillOpacity>) -> FillOpacity {
        chosen.unwrap_or(match self {
            Backdrop::Plain => FillOpacity::PLAIN,
            Backdrop::Blurred => FillOpacity::BLURRED,
        })
    }
}

impl FillOpacity {
    /// The default over a plain backdrop: nearly opaque, readable over
    /// anything. A design choice.
    pub const PLAIN: FillOpacity = FillOpacity(0.86);

    /// The default over a blur: lighter, so the blur shows, and at the
    /// user's choice of 0.8 or more, so a card stays readable over a busy
    /// background for anyone who just turns blur on.
    pub const BLURRED: FillOpacity = FillOpacity(0.8);

    pub fn value(self) -> f32 {
        self.0
    }
}

impl fmt::Display for FillOpacity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl TryFrom<f32> for FillOpacity {
    type Error = String;

    fn try_from(value: f32) -> Result<Self, String> {
        if (0.0..=1.0).contains(&value) {
            Ok(FillOpacity(value))
        } else {
            Err(format!("{value} is outside 0 to 1"))
        }
    }
}

impl FromStr for FillOpacity {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let value: f32 = text
            .trim()
            .parse()
            .map_err(|_| format!("{text:?} isn't a number"))?;
        value.try_into()
    }
}

/// The protocol's global.
const BACKGROUND_EFFECT_GLOBAL: &str = "ext_background_effect_manager_v1";

/// Why the cards can't be blurred.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlurBlocker {
    /// No `ext_background_effect_manager_v1` global.
    NoProtocol,
    /// The global is there, but its capabilities lack `blur` (KWin, for
    /// one, drops it while its Blur effect is off).
    CompositorBlurOff,
    /// Asking the compositor failed, for this reason.
    Unanswered(String),
}

impl fmt::Display for BlurBlocker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BlurBlocker::NoProtocol => write!(
                f,
                "the compositor has no {BACKGROUND_EFFECT_GLOBAL} (niri 26.04, Hyprland 0.56 \
                 and KDE Plasma 6.7 have it; Sway doesn't)"
            ),
            BlurBlocker::CompositorBlurOff => write!(
                f,
                "the compositor offers {BACKGROUND_EFFECT_GLOBAL} but says it can't blur now \
                 (on KDE, the Blur desktop effect may be off)"
            ),
            BlurBlocker::Unanswered(reason) => write!(f, "{reason}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_opacity_is_a_number_from_0_to_1() {
        assert_eq!(
            "0.8".parse::<FillOpacity>().map(FillOpacity::value),
            Ok(0.8)
        );
        assert_eq!("1".parse::<FillOpacity>().map(FillOpacity::value), Ok(1.0));
        assert!("1.2".parse::<FillOpacity>().is_err());
        assert!("-0.1".parse::<FillOpacity>().is_err());
        assert!("high".parse::<FillOpacity>().is_err());
    }

    #[test]
    fn a_chosen_opacity_wins_over_either_backdrops_default() {
        let chosen = FillOpacity(0.5);
        assert_eq!(Backdrop::Plain.fill(Some(chosen)), chosen);
        assert_eq!(Backdrop::Blurred.fill(Some(chosen)), chosen);
        assert_eq!(Backdrop::Plain.fill(None), FillOpacity::PLAIN);
        assert_eq!(Backdrop::Blurred.fill(None), FillOpacity::BLURRED);
    }
}
