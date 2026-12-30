mod file;
pub(crate) use file::{import, read_design};
pub(crate) use globe_engine::engine::cli::theme::appearance::{
    BUILT_INS, Color, Colors, Design, Mode, Preferences, Syntax, Tone, built_in_id,
};

#[cfg(test)]
mod tests {
    use super::*;
    use globe_engine::engine::cli::theme::appearance::ORBIT;

    #[test]
    fn device_settings_and_exports_never_replace_project_colors_or_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let projects = dir.path().join("spaces.json");
        let original = br#"{"projects":["existing"]}"#;
        std::fs::write(&projects, original).unwrap();
        let path = dir.path().join("appearance.json");
        let mut prefs = Preferences::read(&path).unwrap();
        let design = import(
            br##"{
            "name":"Tide","appearance":"light","canvas":"#fbf8f2","accent":"#783514"
        }"##,
        )
        .unwrap();
        prefs.install(design.clone(), None).unwrap();
        prefs.select(Tone::Dark, "Iris");
        prefs.select(Tone::Light, "Tide");
        prefs.mode = Mode::System;
        prefs.code_font = Some("My Code".into());
        prefs.text_font = Some("My Font".into());
        prefs.write(&path).unwrap();
        let mut loaded = Preferences::read(&path).unwrap();
        assert_eq!(loaded, prefs);
        assert_eq!(loaded.current(Tone::Light), design.colors);
        assert_eq!(loaded.current(Tone::Dark).canvas, Color(0x1d1929));
        assert!(loaded.install(design.clone(), None).is_err());
        assert!(design.write_new(&projects).is_err());
        let export = dir.path().join("tide.json");
        design.write_new(&export).unwrap();
        assert_eq!(read_design(&export).unwrap(), design);
        let renamed = Design {
            name: "Tidepool".into(),
            ..design
        };
        loaded.install(renamed, Some("Tide")).unwrap();
        assert_eq!(loaded.selected(Tone::Light), "Tidepool");
        loaded.remove("Tidepool");
        assert_eq!(loaded.selected(Tone::Light), ORBIT);
        assert_eq!(loaded.selected(Tone::Dark), "Iris");
        assert_eq!(std::fs::read(&projects).unwrap(), original);
    }

    #[test]
    fn imports_vs_code_workbench_and_syntax_colors_without_loading_includes() {
        let theme = import(
            br##"{
            // VS Code accepts JSON with comments and trailing commas.
            "name":"Night", "type":"dark", "include":"missing.json",
            "colors":{"editor.background":"#171f2a","editor.foreground":"#e1ebef",
                "focusBorder":"#74ccff", "sideBar.background":"#121923"},
            "tokenColors":[
                {"scope":"keyword.control, storage.type","settings":{"foreground":"#de9dfa"}},
                {"scope":["string.quoted","constant.numeric"],"settings":{"foreground":"#9dfab4"}},
            ],
        }"##,
        )
        .unwrap();
        assert_eq!(theme.colors.canvas, Color(0x171f2a));
        assert_eq!(theme.colors.text, Some(Color(0xe1ebef)));
        assert_eq!(theme.colors.accent, Some(Color(0x74ccff)));
        assert_eq!(theme.colors.sidebar, Some(Color(0x121923)));
        assert_eq!(theme.colors.syntax.keyword, Some(Color(0xde9dfa)));
        assert_eq!(theme.colors.syntax.string, Some(Color(0x9dfab4)));
        assert_eq!(theme.colors.syntax.number, Some(Color(0x9dfab4)));
        assert_eq!(
            import(&serde_json::to_vec(&theme.export()).unwrap()).unwrap(),
            theme
        );
    }

    #[test]
    fn imports_seed_and_exported_themes_without_losing_the_other_variant() {
        let partial = import(
            br##"{
            "version":1, "name":"Accent only", "appearance":"light", "colors":{"accent":"#144093"}
        }"##,
        )
        .unwrap();
        assert_eq!(partial.colors.canvas, Color(0xfcfcfc));
        assert_eq!(partial.colors.accent, Some(Color(0x144093)));

        let night = import(
            br##"{
            "name": "Nightfall", "appearance": "dark",
            "canvas":"#1a1b26", "accent":"#7aa2f7",
            "colors":{"terminalSelection":"#292e42","error":"#f7768e"}
        }"##,
        )
        .unwrap();
        assert_eq!(night.colors.canvas, Color(0x1a1b26));
        assert_eq!(night.colors.accent, Some(Color(0x7aa2f7)));
        assert_eq!(night.colors.error, Some(Color(0xf7768e)));
        assert_eq!(night.for_tone(Tone::Light), None);
        let pair = import(
            br##"{
            "version":1, "name":"Harbor", "appearance":"light",
            "colors":{"canvas":"oklch(0.974199 0.002856 241.597)", "accent":"#2672af"},
            "variants":{"dark":{"canvas":"#17212b","accent":"#70b9ee"}},
            "syntax":{"dark":{"keyword":{"color":"#ac88ef"}}},
            "css":"body { display: none }"
        }"##,
        )
        .unwrap();
        assert_eq!(pair.colors.canvas, Color(0xf5f7f8));
        assert_eq!(
            pair.for_tone(Tone::Dark).unwrap().syntax.keyword,
            Some(Color(0xac88ef))
        );
        for design in [night, pair] {
            let file = design.export();
            assert_eq!(file["version"], 1);
            assert!(file["colors"]["canvas"].as_str().unwrap().starts_with('#'));
            assert!(file.get("css").is_none());
            assert_eq!(import(&serde_json::to_vec(&file).unwrap()).unwrap(), design);
        }
    }

    #[test]
    fn system_keeps_themes_paired_and_a_manual_choice_stays_put() {
        let mut prefs = Preferences::default();
        prefs.mode = Mode::System;
        prefs.select(Tone::Light, "Grove");
        prefs.select(Tone::Dark, "Ocean");
        assert_eq!(prefs.current(Tone::Light).canvas, Color(0xf3f7f4));
        assert_eq!(prefs.current(Tone::Dark).canvas, Color(0x17212b));
        prefs.mode = Mode::Light;
        assert_eq!(prefs.current(Tone::Dark).canvas, Color(0xf3f7f4));
        prefs.mode = prefs.mode.next();
        assert_eq!(prefs.current(Tone::Light).canvas, Color(0x17212b));
        prefs.mode = prefs.mode.next();
        assert_eq!(prefs.mode, Mode::System);
    }
}
