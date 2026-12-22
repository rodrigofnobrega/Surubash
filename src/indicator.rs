use std::time::Duration;

use gtk4::accessible;
use gtk4::prelude::*;

use crate::alert::Outcome;
use crate::status::{Finished, Status, clock, now};

/// Classes da linha em cada estado, uma por vez. O CSS desenha o ladrilho a partir delas.
const CLASSES: [&str; 4] = ["idle", "running", "done", "failed"];

/// Troca o estado de uma linha da barra lateral. Vazio quer dizer sem estado.
pub fn set_state(row: &gtk4::ListBoxRow, class: &str) {
    for other in CLASSES.into_iter().filter(|other| *other != class) {
        row.remove_css_class(other);
    }
    if !class.is_empty() {
        row.add_css_class(class);
    }
}

/// Mostra na linha da barra lateral se o shell está processando e há quanto tempo.
#[derive(Clone)]
pub struct Indicator {
    row: gtk4::ListBoxRow,
    /// Desenhado pelo CSS porque o servidor Broadway, usado nos testes, cai quando
    /// duas linhas redesenham o mesmo ícone do tema.
    pub icon: gtk4::Label,
    /// Cronômetro ou resultado da tarefa em destaque.
    pub note: gtk4::Label,
}

impl Indicator {
    pub fn new(row: &gtk4::ListBoxRow) -> Self {
        let icon = gtk4::Label::builder()
            .valign(gtk4::Align::Center)
            .css_classes(["tile"])
            .build();
        let note = gtk4::Label::builder()
            .visible(false)
            .css_classes(["note", "numeric"])
            .build();
        Self {
            row: row.clone(),
            icon,
            note,
        }
    }

    pub fn is_processing(&self) -> bool {
        self.row.has_css_class("running")
    }

    /// O destaque cobre o estado do shell, que continua na dica. Sem nenhum dos dois,
    /// só o espaço do ladrilho aparece. Devolve quanto falta para o cronômetro mudar, se ele estiver à vista.
    pub fn show(&self, status: Option<&Status>, highlight: Option<Outcome>) -> Option<Duration> {
        let running = status.and_then(|status| status.running.as_ref());
        let elapsed = running
            .filter(|_| highlight.is_none())
            .map(|running| now().saturating_sub(running.start));
        let (class, symbol, state) = match (highlight, status, running) {
            (Some(outcome @ Outcome::Done), ..) => {
                (outcome.class(), outcome.symbol(), "Tarefa concluída")
            }
            (Some(outcome), ..) => (outcome.class(), outcome.symbol(), "Tarefa com erro"),
            (_, None, _) => ("", "", ""),
            (_, _, None) => ("idle", "", "Parado"),
            _ => ("running", "", "Processando"),
        };
        let note = highlight.map(Outcome::note).or(elapsed.map(clock));
        self.note.set_visible(note.is_some());
        self.note.set_text(&note.unwrap_or_default());
        self.icon.set_text(symbol);
        set_state(&self.row, class);
        self.icon
            .update_property(&[accessible::Property::Label(state)]);
        self.row
            .update_property(&[accessible::Property::Description(state)]);
        let result = highlight.map(|_| format!("{state}, não vista"));
        let lines: Vec<String> = result.into_iter().chain(tooltip(status)).collect();
        let tooltip = (!lines.is_empty()).then(|| lines.join("\n"));
        self.row.set_tooltip_text(tooltip.as_deref());
        elapsed.map(until_next_second)
    }
}

/// Com uma folga, porque o `/proc/uptime` só tem centésimos.
fn until_next_second(elapsed: Duration) -> Duration {
    Duration::from_millis(1010 - u64::from(elapsed.subsec_millis()))
}

fn tooltip(status: Option<&Status>) -> Option<String> {
    let status = status?;
    let state = match &status.running {
        None => "Parado".into(),
        Some(running) if running.command.is_empty() => "Processando".into(),
        Some(running) => format!("Processando: {}", running.command),
    };
    let last = status.last.as_ref().map(describe);
    Some(last.map_or(state.clone(), |last| format!("{state}\n{last}")))
}

fn describe(last: &Finished) -> String {
    let result = format!("{}, código {}", clock(last.duration()), last.code);
    if last.command.is_empty() {
        return format!("Último comando: {result}");
    }
    format!("Último comando: {} ({result})", last.command)
}
