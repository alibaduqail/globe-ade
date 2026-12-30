//! Provider logos. Sources are listed in `assets/providers/README.md`.
use crate::accounts::Provider;
use gpui::{prelude::*, *};

fn shape(provider: Provider) -> Svg {
    let data: &[u8] = match provider {
        Provider::Acp => include_bytes!("../../../assets/globe-mark.svg"),
        Provider::Claude => include_bytes!("../../../assets/providers/claude.svg"),
        Provider::Codex => include_bytes!("../../../assets/providers/chatgpt.svg"),
    };
    svg().data(data).flex_shrink_0()
}

/// The bare logo, for use beside a provider or model name.
pub(crate) fn mark(provider: Provider, size: impl Into<Length> + Clone) -> Svg {
    shape(provider).size(size).text_color(rgb(match provider {
        Provider::Claude => 0xd97757,
        Provider::Codex => 0xffffff,
        Provider::Acp => 0x8be5cb,
    }))
}

/// The logo on a tile, coloured like the provider's own app icon.
pub(crate) fn tile(provider: Provider) -> Div {
    sized_tile(provider, px(40.))
}

pub(crate) fn sized_tile(provider: Provider, size: Pixels) -> Div {
    let (background, logo) = match provider {
        Provider::Claude => (0xd97757, 0xffffff),
        Provider::Codex => (0xffffff, 0x0d0d0d),
        Provider::Acp => (0x17342e, 0x8be5cb),
    };
    div()
        .size(size)
        .flex_shrink_0()
        .rounded(size * 0.30)
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(background))
        .child(shape(provider).size(size * 0.625).text_color(rgb(logo)))
}
