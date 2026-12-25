//! One palette for the entire application, independent of project themes.
use gpui::{Image, ImageFormat, ImageSource};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Icon {
    Jade,
    Sage,
    Spruce,
    Glacier,
    Periwinkle,
    Silver,
    SeaGlass,
    Celadon,
    Malachite,
    Lagoon,
    BlackJade,
    #[default]
    #[serde(other)]
    DeepJade,
}

impl Icon {
    pub const ALL: [Self; 12] = [
        Self::DeepJade,
        Self::Jade,
        Self::Sage,
        Self::Spruce,
        Self::Glacier,
        Self::Periwinkle,
        Self::Silver,
        Self::SeaGlass,
        Self::Celadon,
        Self::Malachite,
        Self::Lagoon,
        Self::BlackJade,
    ];

    fn artwork(self) -> (&'static str, &'static [u8]) {
        match self {
            Self::DeepJade => (
                "Deep Jade",
                include_bytes!("../../../assets/icons/deep-jade.png"),
            ),
            Self::Jade => ("Jade", include_bytes!("../../../assets/icons/jade.png")),
            Self::Sage => ("Sage", include_bytes!("../../../assets/icons/sage.png")),
            Self::Spruce => ("Spruce", include_bytes!("../../../assets/icons/spruce.png")),
            Self::Glacier => (
                "Glacier",
                include_bytes!("../../../assets/icons/glacier.png"),
            ),
            Self::Periwinkle => (
                "Periwinkle",
                include_bytes!("../../../assets/icons/periwinkle.png"),
            ),
            Self::Silver => ("Silver", include_bytes!("../../../assets/icons/silver.png")),
            Self::SeaGlass => (
                "Sea Glass",
                include_bytes!("../../../assets/icons/sea-glass.png"),
            ),
            Self::Celadon => (
                "Celadon",
                include_bytes!("../../../assets/icons/celadon.png"),
            ),
            Self::Malachite => (
                "Malachite",
                include_bytes!("../../../assets/icons/malachite.png"),
            ),
            Self::Lagoon => ("Lagoon", include_bytes!("../../../assets/icons/lagoon.png")),
            Self::BlackJade => (
                "Black Jade",
                include_bytes!("../../../assets/icons/black-jade.png"),
            ),
        }
    }

    pub fn name(self) -> &'static str {
        self.artwork().0
    }

    pub fn preview(self) -> ImageSource {
        static PREVIEWS: LazyLock<[Arc<Image>; Icon::ALL.len()]> = LazyLock::new(|| {
            Icon::ALL.map(|icon| {
                Arc::new(Image::from_bytes(
                    ImageFormat::Png,
                    icon.artwork().1.to_vec(),
                ))
            })
        });
        ImageSource::Image(
            PREVIEWS[Self::ALL
                .iter()
                .position(|&v| v == self)
                .expect("listed icon")]
            .clone(),
        )
    }

    pub fn apply(self) {
        #[cfg(target_os = "macos")]
        {
            use objc2::{AnyThread, MainThreadMarker};
            use objc2_app_kit::{NSApplication, NSImage, NSImageView};
            use objc2_foundation::NSData;

            let Some(main) = MainThreadMarker::new() else {
                return;
            };
            let data = NSData::with_bytes(self.artwork().1);
            if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
                let tile = NSApplication::sharedApplication(main).dockTile();
                let view = NSImageView::imageViewWithImage(&image, main);
                tile.setContentView(Some(&view));
                tile.display();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Icon;

    /// Twelve pictures of 1024 pixels were an eighth of the download, and 50 MB of
    /// memory while Settings showed them.
    #[test]
    fn the_artwork_is_as_large_as_the_dock_draws_it() {
        for icon in Icon::ALL {
            // A PNG file gives its width and height right after its signature.
            let size = &icon.artwork().1[16..24];
            assert_eq!(size, [0, 0, 1, 0, 0, 0, 1, 0], "{}", icon.name());
        }
    }
}
