//! Asks the compositor whether it can blur behind a surface, on a Wayland
//! connection of its own: GTK binds `ext_background_effect_manager_v1` but
//! keeps its capabilities to itself. Capabilities belong to the compositor,
//! not to a connection, so a second connection sees the same answer.

use cablegram::model::backdrop::CompositorBlur;
use wayland_client::globals::{BindError, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_manager_v1::{
    Capability, Event, ExtBackgroundEffectManagerV1,
};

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

/// What the compositor at `WAYLAND_DISPLAY` offers for blurring.
pub fn probe() -> Result<CompositorBlur, String> {
    let connection =
        Connection::connect_to_env().map_err(|e| format!("cannot reach the compositor: {e}"))?;
    let (globals, mut queue) = registry_queue_init::<Capabilities>(&connection)
        .map_err(|e| format!("cannot list the compositor's globals: {e}"))?;
    // Bound only for its capabilities event; the connection closes on return.
    let _manager: ExtBackgroundEffectManagerV1 = match globals.bind(&queue.handle(), 1..=1, ()) {
        Ok(manager) => manager,
        Err(BindError::NotPresent) => return Ok(CompositorBlur::NoProtocol),
        Err(e) => return Err(format!("cannot bind the background-effect global: {e}")),
    };
    let mut capabilities = Capabilities(None);
    // The protocol sends capabilities when the global is bound.
    queue
        .roundtrip(&mut capabilities)
        .map_err(|e| format!("lost the compositor while asking about blur: {e}"))?;
    match capabilities.0 {
        Some(flags) if flags & Capability::Blur.bits() != 0 => Ok(CompositorBlur::On),
        Some(_) => Ok(CompositorBlur::Off),
        None => Err("the compositor sent no background-effect capabilities".into()),
    }
}
