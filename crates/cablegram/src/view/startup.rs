//! What the view needs before it can draw anything, found out at startup so
//! the popup fails then, with a message saying what to fix, rather than at
//! the first plug or silently: a GPU adapter for wgpu, and the desktop's
//! sans-serif font.

use std::borrow::Cow;
use std::ffi::CString;
use std::path::PathBuf;

use iced::Font;
use iced_wgpu::wgpu;

/// The GPU adapter wgpu finds on the backends iced would use
/// (`WGPU_BACKEND`, else all, as `iced_wgpu`'s compositor does), named for
/// the log. Without one, iced_exwlshell panics when the first card's surface opens
/// (`window.rs`, "Cannot create compositor").
///
/// Asks for the adapter as iced_wgpu's compositor does (`WGPU_BACKEND` and
/// `WGPU_POWER_PREF`, `compositor.rs` at the iced fork's rev), without a
/// surface to be compatible with, and names it.
pub fn gpu_adapter() -> Result<String, String> {
    let backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::all());
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends,
        ..Default::default()
    });
    let options = wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::from_env()
            .unwrap_or(wgpu::PowerPreference::HighPerformance),
        compatible_surface: None,
        force_fallback_adapter: false,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .map_err(|e| format!("cannot start a runtime to ask for a GPU: {e}"))?;
    match runtime.block_on(instance.request_adapter(&options)) {
        Ok(adapter) => {
            let info = adapter.get_info();
            Ok(format!("{} ({:?})", info.name, info.backend))
        }
        Err(e) => Err(format!(
            "no GPU adapter ({e}): no Vulkan or OpenGL (EGL) driver found. On NixOS, enable \
             hardware.graphics; with Home Manager on another distribution, enable \
             targets.genericLinux.gpu (or use nixGL); elsewhere, install Mesa or your GPU \
             vendor's driver"
        )),
    }
}

/// Makes wgpu prefer the low-power GPU (the integrated one on a laptop with
/// two), unless `WGPU_POWER_PREF` says otherwise: iced_wgpu asks for the
/// high-performance one, and cablegram keeps its device open between cards,
/// which on a discrete GPU can keep it from powering down. Call before any
/// other thread starts.
pub fn prefer_low_power_gpu() {
    if std::env::var_os("WGPU_POWER_PREF").is_none() {
        // SAFETY: called first in `main`, before any thread exists that
        // could read the environment.
        unsafe { std::env::set_var("WGPU_POWER_PREF", "low") };
    }
}

/// The face fontconfig matches best for `sans-serif`, as `fc-match
/// sans-serif` reports it (`FcConfigSubstitute`, `FcDefaultSubstitute`, then
/// `FcFontMatch`, in the `fontconfig` crate's `Pattern::font_match`): the
/// face the desktop's own text uses, with the user's and the system's rules
/// applied. iced's text stack doesn't ask fontconfig: cosmic-text names
/// "Open Sans" as sans-serif (cosmic-text 0.15 `FontSystem::new_with_fonts`)
/// and falls back to any face, even a serif one.
pub struct CardFont {
    /// The face's family, for `Font::with_name`.
    pub family: &'static str,
    /// The face's file.
    pub file: PathBuf,
}

pub fn card_font() -> Result<CardFont, String> {
    let fc = fontconfig::Fontconfig::new().ok_or("cannot initialise fontconfig")?;
    let mut pattern = fontconfig::Pattern::new(&fc).map_err(|e| format!("fontconfig: {e}"))?;
    let sans = CString::new("sans-serif").expect("no NUL in a literal");
    pattern
        .add_string(fontconfig::FC_FAMILY, &sans)
        .map_err(|e| format!("fontconfig: {e}"))?;
    // With no fonts at all, fontconfig has nothing to match: no pattern, or
    // one without a family or file.
    let found = pattern.font_match().ok().and_then(|face| {
        let family = face.get_string(fontconfig::FC_FAMILY).ok()?.to_owned();
        let file = PathBuf::from(face.get_string(fontconfig::FC_FILE).ok()?);
        Some((family, file))
    });
    let (family, file) = found.ok_or(
        "no font: fontconfig matches nothing for sans-serif; install a font, e.g. DejaVu \
         Sans or Noto Sans",
    )?;
    Ok(CardFont {
        // Lives as long as the process: iced's `Font` names its family with
        // a `&'static str`.
        family: Box::leak(family.into_boxed_str()),
        file,
    })
}

/// Loads `font`'s file into iced's font system, so the family is there
/// whatever fontdb's own scan of the font directories found, and returns
/// iced's `Font` for it.
pub fn load(font: &CardFont) -> Result<Font, String> {
    let bytes = std::fs::read(&font.file)
        .map_err(|e| format!("cannot read the font {}: {e}", font.file.display()))?;
    iced_graphics::text::font_system()
        .write()
        .expect("iced's font system lock")
        .load_font(Cow::Owned(bytes));
    Ok(Font::with_name(font.family))
}
