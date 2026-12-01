//! Whether the cards can blur what is behind them.
//!
//! GTK blurs behind a surface through the compositor's
//! `ext-background-effect-v1` protocol when the CSS asks for a strong enough
//! `backdrop-filter: blur()` (GTK 4.24, `gdk/wayland/gdksurface-wayland.c`).
//! GTK gives no sign when that can't happen, so cablegram checks each link of
//! the chain itself before asking for blur.

use std::fmt;

/// How the cards' background is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backdrop {
    /// A nearly opaque fill, readable over anything.
    Plain,
    /// A lighter fill over the compositor's blur of what is behind the card.
    Blurred,
}

/// What the compositor offers for blurring behind a surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompositorBlur {
    /// No `ext_background_effect_manager_v1` global.
    NoProtocol,
    /// The global is there, but its capabilities lack `blur` (KWin, for
    /// one, drops it while its Blur effect is off).
    Off,
    On,
}

/// The first GTK release that passes CSS backdrop blur on to the compositor
/// (GTK NEWS, 4.23.3: "GTK supports the ext-background-effect Wayland
/// protocol"; 4.24 is its stable release).
const GTK_WITH_BACKGROUND_EFFECT: (u32, u32) = (4, 24);

/// The protocol's global, as GTK names it in `GDK_WAYLAND_DISABLE`.
const BACKGROUND_EFFECT_GLOBAL: &str = "ext_background_effect_manager_v1";

/// Why the cards can't be blurred.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlurBlocker {
    GtkTooOld { major: u32, minor: u32 },
    DisabledInGtk,
    NoProtocol,
    CompositorBlurOff,
}

impl fmt::Display for BlurBlocker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (major, minor) = GTK_WITH_BACKGROUND_EFFECT;
        match self {
            BlurBlocker::GtkTooOld { major: m, minor: n } => write!(
                f,
                "GTK {m}.{n} can't ask the compositor for blur; it needs GTK {major}.{minor}"
            ),
            BlurBlocker::DisabledInGtk => {
                write!(
                    f,
                    "GDK_WAYLAND_DISABLE turns off {BACKGROUND_EFFECT_GLOBAL}"
                )
            }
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
        }
    }
}

/// Whether GTK at `gtk_version`, with `GDK_WAYLAND_DISABLE` set to
/// `gdk_wayland_disable`, passes a CSS backdrop blur on to the compositor.
/// Checked before asking the compositor, which takes a connection.
pub fn check_gtk(
    gtk_version: (u32, u32),
    gdk_wayland_disable: Option<&str>,
) -> Result<(), BlurBlocker> {
    if gtk_version < GTK_WITH_BACKGROUND_EFFECT {
        let (major, minor) = gtk_version;
        return Err(BlurBlocker::GtkTooOld { major, minor });
    }
    if gdk_wayland_disable.is_some_and(disables_background_effect) {
        return Err(BlurBlocker::DisabledInGtk);
    }
    Ok(())
}

/// Whether the compositor's `compositor` offer blurs behind a surface.
pub fn check_compositor(compositor: CompositorBlur) -> Result<(), BlurBlocker> {
    match compositor {
        CompositorBlur::NoProtocol => Err(BlurBlocker::NoProtocol),
        CompositorBlur::Off => Err(BlurBlocker::CompositorBlurOff),
        CompositorBlur::On => Ok(()),
    }
}

/// Whether a `GDK_WAYLAND_DISABLE` value names the background-effect global.
/// GTK splits the value on any of `:;, \t` and compares whole names
/// (`init_skip_protocols` in `gdk/wayland/gdkdisplay-wayland.c`).
fn disables_background_effect(value: &str) -> bool {
    value
        .split([':', ';', ',', ' ', '\t'])
        .any(|name| name == BACKGROUND_EFFECT_GLOBAL)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GTK: (u32, u32) = GTK_WITH_BACKGROUND_EFFECT;

    #[test]
    fn gtk_4_24_and_later_pass_blur_on() {
        assert_eq!(check_gtk(GTK, None), Ok(()));
        assert_eq!(check_gtk((4, 30), Some("")), Ok(()));
    }

    #[test]
    fn gtk_before_4_24_cannot_ask_for_blur() {
        assert_eq!(
            check_gtk((4, 22), None),
            Err(BlurBlocker::GtkTooOld {
                major: 4,
                minor: 22
            })
        );
        assert!(check_gtk((3, 99), None).is_err());
    }

    #[test]
    fn gdk_wayland_disable_names_the_global_in_any_list_form() {
        for value in [
            "ext_background_effect_manager_v1",
            "wp_presentation,ext_background_effect_manager_v1",
            "wp_presentation:ext_background_effect_manager_v1;x",
            "a ext_background_effect_manager_v1\tb",
        ] {
            assert_eq!(
                check_gtk(GTK, Some(value)),
                Err(BlurBlocker::DisabledInGtk),
                "{value}"
            );
        }
    }

    #[test]
    fn gdk_wayland_disable_matches_whole_names_only() {
        for value in ["wp_presentation", "ext_background_effect_manager_v10"] {
            assert_eq!(check_gtk(GTK, Some(value)), Ok(()));
        }
    }

    #[test]
    fn the_compositor_must_offer_the_protocol_with_blur() {
        assert_eq!(check_compositor(CompositorBlur::On), Ok(()));
        assert_eq!(
            check_compositor(CompositorBlur::NoProtocol),
            Err(BlurBlocker::NoProtocol)
        );
        assert_eq!(
            check_compositor(CompositorBlur::Off),
            Err(BlurBlocker::CompositorBlurOff)
        );
    }
}
