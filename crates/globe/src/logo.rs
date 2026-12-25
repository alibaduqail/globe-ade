//! Provider logos. Sources are listed in `assets/providers/README.md`.
use crate::accounts::Provider;
use gpui::{prelude::*, *};

fn shape(provider: Provider) -> Svg {
    let data: &[u8] = match provider {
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
    }))
}

/// The logo on a tile, coloured like the provider's own app icon.
pub(crate) fn tile(provider: Provider, size: Pixels) -> Div {
    let (background, logo) = match provider {
        Provider::Claude => (0xd97757, 0xffffff),
        Provider::Codex => (0xffffff, 0x0d0d0d),
    };
    div()
        .size(size)
        .flex_shrink_0()
        .rounded(size * 0.3)
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(background))
        .child(shape(provider).size(size * 0.625).text_color(rgb(logo)))
}

/// Grok Bot uses a letter until the logo can be redistributed.
pub(crate) fn cloud(maker: globe_engine::board::Maker, size: Pixels) -> Div {
    match maker {
        globe_engine::board::Maker::Chatgpt => tile(Provider::Codex, size),
        globe_engine::board::Maker::Grok => div()
            .size(size)
            .flex_shrink_0()
            .rounded(size * 0.3)
            .bg(rgb(0xe9e6f2))
            .text_color(rgb(0x0d0d0d))
            .text_size(size * 0.55)
            .font_weight(FontWeight::SEMIBOLD)
            .flex()
            .items_center()
            .justify_center()
            .child("G"),
    }
}
