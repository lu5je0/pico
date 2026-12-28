//! One-time import before config.toml exists. Never consult the old files
//! after creation, even if TOML parsing fails.
use super::{Insets, read_or};
use anyhow::{Context, Result, bail};
use std::path::Path;
use toml_edit::{ArrayOfTables, InlineTable, Item, Table, value};

pub(super) fn convert(dir: &Path, host: &str) -> Result<String> {
    let old: serde_json::Value = serde_json::from_str(&read_or(&dir.join("settings.json"), "{}")?)?;
    let mut doc = toml_edit::ser::to_document(old.as_object().context("settings.json 应为对象")?)?;
    let local = read_or(&dir.join("local.conf"), "")?;
    let mut rule = Table::new();
    let mut when = InlineTable::new();
    when.insert("host", host.into());
    rule.insert("when", value(when));
    for line in local.lines() {
        let mut parts = line.split('#').next().unwrap().split_whitespace();
        let Some(key) = parts.next() else { continue };
        let field = match (key, parts.collect::<Vec<_>>().as_slice()) {
            ("font_size", [pt]) => value(pt.parse::<f64>()?),
            ("safe_area", [t, r, b, l]) => {
                let area = Insets {
                    top: t.parse()?,
                    right: r.parse()?,
                    bottom: b.parse()?,
                    left: l.parse()?,
                };
                value(
                    toml_edit::ser::to_document(&area)?
                        .into_table()
                        .into_inline_table(),
                )
            }
            ("step_resize" | "vsync", ["yes"]) => value(true),
            ("step_resize" | "vsync", ["no"]) => value(false),
            _ => bail!("无法迁移 local.conf 中的 {key}"),
        };
        rule.insert(key, field);
    }
    if rule.len() > 1 {
        let mut rows = ArrayOfTables::new();
        rows.push(rule);
        doc.insert("rules", Item::ArrayOfTables(rows));
    }
    Ok(doc.to_string())
}
