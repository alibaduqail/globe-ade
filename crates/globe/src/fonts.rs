//! A Linux computer may have none of the fonts that GPUI falls back to, and GPUI
//! panics at the first text then. Globe brings one of them for that case.

/// What GPUI tries when it can’t find a font.
const KNOWN: [&str; 10] = [
    "Lilex",
    "IBM Plex Sans",
    "Helvetica",
    "Segoe UI",
    "Ubuntu",
    "Adwaita Sans",
    "Cantarell",
    "Noto Sans",
    "DejaVu Sans",
    "Arial",
];
const NOTO_SANS: &[u8] = include_bytes!("../../../assets/fonts/NotoSans-Regular.ttf");

/// Call it before the component library starts, which already looks fonts up.
pub(crate) fn add_missing(cx: &gpui::App) {
    let fonts = cx.text_system();
    if none_known(&fonts.all_font_names())
        && let Err(error) = fonts.add_fonts(vec![NOTO_SANS.into()])
    {
        eprintln!("Globe couldn’t load its own font. Install one, such as DejaVu Sans: {error:#}");
    }
}

fn none_known(installed: &[String]) -> bool {
    !installed.iter().any(|font| KNOWN.contains(&font.as_str()))
}

#[cfg(test)]
mod tests {
    use super::{KNOWN, NOTO_SANS, none_known};

    #[test]
    fn globe_brings_a_font_only_where_gpui_would_find_none() {
        let fonts = |names: &[&str]| names.iter().map(|&name| name.into()).collect::<Vec<_>>();
        assert!(!none_known(&fonts(&["Courier", "DejaVu Sans"])));
        // A name that only starts like a usual one doesn't count for GPUI.
        assert!(none_known(&fonts(&["DejaVu Sans Mono", "Liberation Sans"])));
        assert!(none_known(&[]));
        // The file has the name that GPUI asks for.
        let name: Vec<u8> = "Noto Sans"
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        assert!(NOTO_SANS.windows(name.len()).any(|part| part == name));
        assert!(KNOWN.contains(&"Noto Sans"));
    }
}
