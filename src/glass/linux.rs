use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry::WlRegistry,
};
use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_manager_v1::{
    Capability, Event, ExtBackgroundEffectManagerV1,
};
use wayland_protocols_plasma::blur::client::org_kde_kwin_blur_manager::OrgKdeKwinBlurManager;

#[derive(Default)]
struct Answer {
    blurs: bool,
}

pub fn ask() -> Option<bool> {
    let connection = Connection::connect_to_env().ok()?;
    let (globals, mut queue) = registry_queue_init::<Answer>(&connection).ok()?;
    let handle = queue.handle();
    let mut answer = Answer::default();
    if globals.bind::<ExtBackgroundEffectManagerV1, _, _>(&handle, 1..=1, ()).is_ok() {
        queue.roundtrip(&mut answer).ok()?;
        return Some(answer.blurs);
    }
    // Plasma up to 6.6 only offers this one while its blur is switched on.
    let interface = OrgKdeKwinBlurManager::interface().name;
    Some(globals.contents().with_list(|list| list.iter().any(|g| g.interface == interface)))
}

impl Dispatch<ExtBackgroundEffectManagerV1, ()> for Answer {
    fn event(
        answer: &mut Self,
        _: &ExtBackgroundEffectManagerV1,
        event: Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Event::Capabilities { flags: WEnum::Value(flags) } = event {
            answer.blurs = flags.contains(Capability::Blur);
        }
    }
}

delegate_noop!(Answer: ignore OrgKdeKwinBlurManager);

impl Dispatch<WlRegistry, GlobalListContents> for Answer {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
