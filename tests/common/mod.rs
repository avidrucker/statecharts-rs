//! Helpers shared by the integration tests.
#![allow(dead_code)]

/// The chart's text with every state, parallel, final, initial and history child of `<scxml>`
/// moved into `<state id="_root">`, which takes over the chart's `initial`; the `<scxml>` element
/// starts in `_root`. Its data model and scripts stay where they were.
pub fn wrap_in_root(text: &str) -> Result<String, String> {
    let doc = roxmltree::Document::parse(text).map_err(|e| e.to_string())?;
    let root = doc.root_element();
    let start = root.range().start;
    let tag_end = start + text[start..].find('>').ok_or("no end to the <scxml> tag")? + 1;
    let initial = root.attribute("initial");
    let mut open = text[start..tag_end].to_string();
    open = match initial {
        Some(v) => open.replacen(&format!("initial=\"{v}\""), "initial=\"_root\"", 1),
        None => open.replacen("<scxml", "<scxml initial=\"_root\"", 1),
    };
    let (mut outside, mut inside) = (String::new(), String::new());
    for child in root.children().filter(|c| c.is_element()) {
        let part = &text[child.range()];
        match child.tag_name().name() {
            "state" | "parallel" | "final" | "initial" | "history" => inside.push_str(part),
            _ => outside.push_str(part),
        }
        inside.push('\n');
    }
    let wrapper = match initial {
        Some(v) => format!("<state id=\"_root\" initial=\"{v}\">"),
        None => "<state id=\"_root\">".to_string(),
    };
    Ok(format!("{}{open}{outside}{wrapper}{inside}</state></scxml>", &text[..start]))
}
