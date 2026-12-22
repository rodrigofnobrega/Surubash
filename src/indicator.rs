use std::time::Duration;

use gtk4::accessible;
use gtk4::prelude::*;

use crate::status::{Finished, Status, clock, now};

/// Mostra na linha da barra lateral se o shell está processando e há quanto tempo.
#[derive(Clone)]
pub struct Indicator {
    row: gtk4::ListBoxRow,
    /// É texto porque o servidor Broadway, usado nos testes, cai quando duas linhas
    /// redesenham o mesmo ícone do tema.
    pub icon: gtk4::Label,
    pub time: gtk4::Label,
}

impl Indicator {
    pub fn new(row: &gtk4::ListBoxRow) -> Self {
        let icon = gtk4::Label::builder().visible(false).build();
        let time = gtk4::Label::builder()
            .visible(false)
            .css_classes(["numeric"])
            .build();
        Self {
            row: row.clone(),
            icon,
            time,
        }
    }

    pub fn is_processing(&self) -> bool {
        // `is_visible` seria falso com a janela ainda por aparecer.
        self.time.get_visible()
    }

    /// Sem estado conhecido, nada aparece. Devolve quanto falta para o próximo segundo.
    pub fn show(&self, status: Option<&Status>) -> Option<Duration> {
        let running = status.and_then(|status| status.running.as_ref());
        let elapsed = running.map(|running| now().saturating_sub(running.start));
        self.icon.set_visible(status.is_some());
        self.time.set_visible(running.is_some());
        if let Some(elapsed) = elapsed {
            self.time.set_text(&clock(elapsed));
        }
        let (icon, state) = match (status, running) {
            (None, _) => ("", ""),
            (_, None) => ("○", "Parado"),
            _ => ("●", "Processando"),
        };
        self.icon.set_text(icon);
        self.icon
            .update_property(&[accessible::Property::Label(state)]);
        self.row
            .update_property(&[accessible::Property::Description(state)]);
        self.row.set_tooltip_text(tooltip(status).as_deref());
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
