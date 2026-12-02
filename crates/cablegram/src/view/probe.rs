//! Asks the compositor, on a Wayland connection of its own before the UI
//! starts, what the popup needs from it: the layer-shell protocol, and, when
//! blur is wanted, whether it can blur behind a surface. iced_exwlshell binds
//! `ext_background_effect_manager_v1` itself but ignores its capabilities
//! event (`exwlshellev` 0.21.4, `src/blur.rs`), so they are asked here.
//! Capabilities belong to the compositor, not to a connection, so a second
//! connection sees the same answer.

use cablegram::model::backdrop::BlurBlocker;
use wayland_client::globals::{BindError, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_manager_v1::{
    Capability, Event, ExtBackgroundEffectManagerV1,
};

/// The layer-shell global the popup's surfaces are made with.
const LAYER_SHELL_GLOBAL: &str = "zwlr_layer_shell_v1";

/// What the compositor offers.
pub struct Compositor {
    pub layer_shell: bool,
    /// Whether it can blur behind a surface, or why not; asked only when
    /// blur is wanted.
    pub blur: Option<Result<(), BlurBlocker>>,
}

/// The capabilities the manager sent, once it has.
struct Capabilities(Option<u32>);

impl Dispatch<WlRegistry, GlobalListContents> for Capabilities {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as wayland_client::Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtBackgroundEffectManagerV1, ()> for Capabilities {
    fn event(
        state: &mut Self,
        _: &ExtBackgroundEffectManagerV1,
        event: Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Event::Capabilities { flags } = event {
            state.0 = Some(flags.into());
        }
    }
}

/// What the compositor on `connection` offers.
pub fn probe(connection: &Connection, want_blur: bool) -> Result<Compositor, String> {
    let (globals, mut queue) = registry_queue_init::<Capabilities>(connection)
        .map_err(|e| format!("cannot list the compositor's globals: {e}"))?;
    let layer_shell = globals.contents().with_list(|list| {
        list.iter()
            .any(|global| global.interface == LAYER_SHELL_GLOBAL)
    });
    let blur = want_blur.then(|| blur(&globals, &mut queue));
    Ok(Compositor { layer_shell, blur })
}

fn blur(
    globals: &wayland_client::globals::GlobalList,
    queue: &mut wayland_client::EventQueue<Capabilities>,
) -> Result<(), BlurBlocker> {
    let unanswered = BlurBlocker::Unanswered;
    // Bound only for its capabilities event.
    let _manager: ExtBackgroundEffectManagerV1 = match globals.bind(&queue.handle(), 1..=1, ()) {
        Ok(manager) => manager,
        Err(BindError::NotPresent) => return Err(BlurBlocker::NoProtocol),
        Err(e) => {
            return Err(unanswered(format!(
                "cannot bind the background-effect global: {e}"
            )));
        }
    };
    let mut capabilities = Capabilities(None);
    // The protocol sends capabilities when the global is bound.
    queue
        .roundtrip(&mut capabilities)
        .map_err(|e| unanswered(format!("lost the compositor while asking about blur: {e}")))?;
    match capabilities.0 {
        Some(flags) if flags & Capability::Blur.bits() != 0 => Ok(()),
        Some(_) => Err(BlurBlocker::CompositorBlurOff),
        None => Err(unanswered(
            "the compositor sent no background-effect capabilities".into(),
        )),
    }
}
