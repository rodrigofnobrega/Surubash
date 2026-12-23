//! Detalhes da conversa do Claude no terminal aberto, no pé da barra lateral.

use std::path::Path;

use gtk4::pango;
use gtk4::prelude::*;

use crate::agent::Agent;
use crate::context::Context;
use crate::session;

const KEYS: [&str; 5] = ["Contexto", "Tokens", "Janela", "Modelo", "Pasta"];
const NO_READING: &str = "sem leitura";

pub struct Details {
    pub area: gtk4::Box,
    name: gtk4::Label,
    values: [gtk4::Label; 5],
}

impl Details {
    pub fn new() -> Self {
        let name = text(&["name"]);
        let grid = gtk4::Grid::builder()
            .column_spacing(8)
            .row_spacing(2)
            .build();
        let values = KEYS.map(|_| text(&["value", "numeric"]));
        for (line, (key, value)) in (0..).zip(KEYS.iter().zip(&values)) {
            let key = gtk4::Label::builder().label(*key).xalign(0.0).build();
            key.add_css_class("key");
            grid.attach(&key, 0, line, 1, 1);
            grid.attach(value, 1, line, 1, 1);
        }
        // O fim do caminho é o que distingue uma pasta da outra.
        values[4].set_ellipsize(pango::EllipsizeMode::Start);
        let area = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .visible(false)
            .css_classes(["details"])
            .build();
        area.append(&name);
        area.append(&grid);
        Self { area, name, values }
    }

    /// Sem agente no terminal aberto, não ocupa espaço.
    pub fn show(&self, agent: Option<&Agent>) {
        self.area.set_visible(agent.is_some());
        let Some(agent) = agent else {
            return;
        };
        let context = agent.context().cloned().unwrap_or_default();
        let name = Some(context.name.as_str()).filter(|name| !name.is_empty());
        set(&self.name, name.unwrap_or("Conversa sem nome"));
        for (label, value) in self.values.iter().zip(values(&context)) {
            set(label, &value);
        }
        let classes: &[&str] = if context.reading.is_some_and(|reading| reading.is_high()) {
            &["value", "numeric", "context", "high"]
        } else {
            &["value", "numeric"]
        };
        self.values[0].set_css_classes(classes);
    }
}

/// O texto inteiro fica na dica, porque os longos são cortados. Os dois são texto puro.
fn set(label: &gtk4::Label, text: &str) {
    label.set_text(text);
    label.set_tooltip_text(Some(text));
}

fn text(classes: &[&str]) -> gtk4::Label {
    gtk4::Label::builder()
        .xalign(0.0)
        .halign(gtk4::Align::Start)
        .single_line_mode(true)
        .ellipsize(pango::EllipsizeMode::End)
        .css_classes(classes.to_vec())
        .build()
}

fn values(context: &Context) -> [String; 5] {
    let unknown = || NO_READING.to_owned();
    let percent = context.reading.map(|reading| {
        let alert = if reading.is_high() { " · alto" } else { "" };
        format!("{}%{alert}", reading.percent)
    });
    let tokens = context.reading.map(|reading| grouped(reading.tokens));
    let window = Some(context.window).filter(|window| *window > 0);
    let model = Some(context.model.clone()).filter(|model| !model.is_empty());
    let folder = Some(&context.folder).filter(|folder| !folder.as_os_str().is_empty());
    [
        percent.unwrap_or_else(unknown),
        tokens.unwrap_or_else(unknown),
        window.map_or_else(unknown, grouped),
        model.unwrap_or_else(unknown),
        folder.map_or_else(unknown, |folder| shorten(folder, &session::home())),
    ]
}

/// A pasta pessoal vira `~`, como no shell.
fn shorten(folder: &Path, home: &Path) -> String {
    let path = match folder.strip_prefix(home) {
        Ok(inside) => Path::new("~").join(inside).display().to_string(),
        Err(_) => folder.display().to_string(),
    };
    crate::skills::clean(path.trim_end_matches('/'))
}

/// Separa os milhares com ponto.
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let groups: Vec<&str> = digits
        .as_bytes()
        .rchunks(3)
        .rev()
        .filter_map(|group| std::str::from_utf8(group).ok())
        .collect();
    groups.join(".")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn descreve_o_contexto() {
        let context = |tokens: u64, percent| {
            Context::parse(&json!({
                "session_id": "a",
                "model": {"display_name": "Opus"},
                "workspace": {"current_dir": "/x/y"},
                "context_window": {
                    "total_input_tokens": tokens,
                    "context_window_size": 1_000_000,
                    "used_percentage": percent,
                },
            }))
            .unwrap()
        };
        let [percent, tokens, window, model, folder] = values(&context(344_120, json!(86)));
        assert_eq!((&*percent, &*tokens), ("86% · alto", "344.120"));
        assert_eq!((&*window, &*model, &*folder), ("1.000.000", "Opus", "/x/y"));
        assert_eq!(values(&context(9, json!(41)))[..2], ["41%", "9"]);
        let empty = values(&context(0, json!(null)));
        assert_eq!(empty[..2], [NO_READING, NO_READING]);
        assert_eq!(values(&Context::default()), [NO_READING; 5]);
    }

    #[test]
    fn encurta_a_pasta_pessoal() {
        let short = |folder: &str| shorten(Path::new(folder), Path::new("/home/ana"));
        assert_eq!(short("/home/ana/a/b"), "~/a/b");
        assert_eq!(short("/home/ana"), "~");
        assert_eq!(short("/home/anabela"), "/home/anabela");
    }
}
