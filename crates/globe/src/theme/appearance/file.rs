use super::{Color, Colors, Design, Syntax, Tone};
use crate::environment::project_config::project_json;
use globe_engine::engine::cli::theme::appearance::read_bytes;
use serde_json::{Value, json};
use std::{io, path::Path};

pub(crate) fn read_design(path: &Path) -> Result<Design, &'static str> {
    let bytes = read_bytes(path).map_err(|e| match e.kind() {
        io::ErrorKind::FileTooLarge => "Choose a theme up to 1 MB.",
        _ => "Couldn’t open this file. Pick a readable theme file.",
    })?;
    import(&bytes)
}

pub(crate) fn import(bytes: &[u8]) -> Result<Design, &'static str> {
    let design = parse(bytes)?;
    design.validate()?;
    Ok(design)
}

fn parse(bytes: &[u8]) -> Result<Design, &'static str> {
    let source: Value = project_json(&mut bytes.to_vec())
        .map_err(|_| "Choose a valid T3 Code or VS Code JSON theme file.")?;
    let workbench = &source["colors"];
    let is_vscode = workbench.get("editor.background").is_some()
        || workbench.get("editorPane.background").is_some();
    let name = if is_vscode {
        source["displayName"]
            .as_str()
            .or_else(|| source["name"].as_str())
            .unwrap_or("VS Code theme")
    } else {
        source["name"].as_str().unwrap_or_default()
    }
    .trim();
    if is_vscode {
        return vscode(name, &source);
    }
    if source.get("version").is_some_and(|version| version != 1) {
        return Err("Only version 1 of T3 Code theme files is supported.");
    }
    let appearance: Tone = serde_json::from_value(source["appearance"].clone())
        .map_err(|_| "A theme needs a light or dark appearance.")?;
    let mut base = source.get("colors").cloned().unwrap_or_else(|| json!({}));
    let Some(values) = base.as_object_mut() else {
        return Err("Theme colors must be a JSON object.");
    };
    for role in ["canvas", "accent"] {
        if let Some(value) = source.get(role) {
            values.entry(role).or_insert_with(|| value.clone());
        }
    }
    let parse = |mut value: Value, tone: Tone| {
        let Some(roles) = value.as_object_mut() else {
            return Err("Theme colors must be a JSON object.");
        };
        let has_canvas = roles.contains_key("canvas");
        if !has_canvas && source["version"] == 1 {
            roles.insert(
                "canvas".into(),
                json!(match tone {
                    Tone::Light => "#fcfcfc",
                    Tone::Dark => "#0a0a0a",
                }),
            );
        }
        let mut colors: Colors = serde_json::from_value(value)
            .map_err(|_| "Check the canvas and other colors in the theme.")?;
        if !has_canvas
            && colors
                == (Colors {
                    canvas: colors.canvas,
                    ..Default::default()
                })
        {
            return Err("Include a canvas, accent, or another supported theme color.");
        }
        colors.syntax = from_t3(&source["syntax"][tone.key()])?;
        Ok::<_, &'static str>(colors)
    };
    let colors = parse(base, appearance)?;
    let other = appearance.other();
    let alternate = match source.get("variants") {
        Some(variants)
            if !variants.is_object()
                || variants
                    .as_object()
                    .is_some_and(|v| v.keys().any(|key| key != other.key())) =>
        {
            return Err("The second palette must use the other appearance.");
        }
        Some(variants) => variants
            .get(other.key())
            .map(|v| parse(v.clone(), other))
            .transpose()?,
        None => None,
    };
    Ok(Design {
        id: None,
        name: name.to_owned(),
        appearance,
        colors,
        alternate,
    })
}

fn vscode(name: &str, source: &Value) -> Result<Design, &'static str> {
    let pick = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| Color::parse(source["colors"][*key].as_str()?).ok())
    };
    let canvas = pick(&["editor.background", "editorPane.background"])
        .ok_or("Check the VS Code editor background color.")?;
    let appearance = match source["type"].as_str() {
        Some("light" | "hc-light") => Tone::Light,
        Some("dark" | "hc-black") => Tone::Dark,
        _ if canvas.luminance() < 0.179 => Tone::Dark,
        _ => Tone::Light,
    };
    let mut colors = Colors {
        canvas,
        accent: pick(&["focusBorder", "button.background", "textLink.foreground"]),
        text: pick(&["editor.foreground", "foreground"]),
        text_muted: pick(&["descriptionForeground"]),
        sidebar: pick(&["sideBar.background"]),
        surface_raised: pick(&["editorWidget.background", "dropdown.background"]),
        error: pick(&["editorError.foreground", "errorForeground"]),
        warning: pick(&["editorWarning.foreground"]),
        ..Default::default()
    };
    for rule in source["tokenColors"].as_array().into_iter().flatten() {
        let Some(color) = rule["settings"]["foreground"]
            .as_str()
            .and_then(|v| Color::parse(v).ok())
        else {
            continue;
        };
        let scope = &rule["scope"];
        let scopes = scope
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(std::slice::from_ref(scope));
        for scope in scopes
            .iter()
            .filter_map(Value::as_str)
            .flat_map(|s| s.split(','))
        {
            match scope.trim().split('.').next() {
                Some("keyword" | "storage") => colors.syntax.keyword = Some(color),
                Some("string") => colors.syntax.string = Some(color),
                Some("constant") if scope.contains("numeric") => colors.syntax.number = Some(color),
                Some("entity" | "support") if scope.contains("function") => {
                    colors.syntax.function = Some(color)
                }
                Some("entity" | "support") if scope.contains("type") => {
                    colors.syntax.r#type = Some(color)
                }
                _ => {}
            }
        }
    }
    Ok(Design {
        id: None,
        name: name.to_owned(),
        appearance,
        colors,
        alternate: None,
    })
}

fn from_t3(styles: &Value) -> Result<Syntax, &'static str> {
    let color = |key: &str| styles[key]["color"].as_str().map(Color::parse).transpose();
    Ok(Syntax {
        keyword: color("keyword")?,
        string: color("string")?,
        number: color("number")?,
        r#type: color("type")?,
        function: color("function")?,
    })
}
