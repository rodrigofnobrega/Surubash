use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{accessible, pango};

use crate::agent::Agent;
use crate::alert::Outcome;
use crate::context::Reading;
use crate::status::{Finished, Status, clock, now};

/// Classes da linha em cada estado, uma por vez. O CSS desenha o ladrilho a partir delas.
const CLASSES: [&str; 5] = ["idle", "running", "waiting", "done", "failed"];
/// Classe da linha com o Claude aberto. Soma-se à do estado.
const AGENT: &str = "agent";
/// Classe da segunda linha quando o contexto está perto do limite.
const HIGH: &str = "high";

/// Troca o estado de uma linha da barra lateral. Vazio quer dizer sem estado.
pub fn set_state(row: &gtk4::ListBoxRow, class: &str) {
    for other in CLASSES.into_iter().filter(|other| *other != class) {
        row.remove_css_class(other);
    }
    if !class.is_empty() {
        row.add_css_class(class);
    }
}

/// Mostra na linha da barra lateral se o shell ou o Claude está processando e há quanto
/// tempo.
#[derive(Clone)]
pub struct Indicator {
    row: gtk4::ListBoxRow,
    /// Desenhado pelo CSS porque o servidor Broadway, usado nos testes, cai quando
    /// duas linhas redesenham o mesmo ícone do tema.
    pub icon: gtk4::Label,
    /// Cronômetro ou resultado da tarefa em destaque.
    pub note: gtk4::Label,
    /// Segunda linha, sob o nome, que identifica um agente.
    pub context: gtk4::Label,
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
        let context = gtk4::Label::builder()
            .halign(gtk4::Align::Start)
            // Ao lado da nota, o texto pode não caber, mas o percentual, no fim, fica.
            .ellipsize(pango::EllipsizeMode::Middle)
            .visible(false)
            .css_classes(["context"])
            .build();
        Self {
            row: row.clone(),
            icon,
            note,
            context,
        }
    }

    pub fn is_processing(&self) -> bool {
        self.row.has_css_class("running")
    }

    /// O destaque cobre o estado do shell ou do agente, que continua na dica. Sem nenhum
    /// deles, só o espaço do ladrilho aparece. Devolve quanto falta para o cronômetro
    /// mudar, se ele estiver à vista.
    pub fn show(
        &self,
        status: Option<&Status>,
        agent: Option<&Agent>,
        highlight: Option<Outcome>,
    ) -> Option<Duration> {
        let start = match agent {
            // Para o shell, a sessão inteira do Claude é um só comando.
            Some(agent) => agent.turn,
            None => status.and_then(|status| Some(status.running.as_ref()?.start)),
        };
        let elapsed = start
            .filter(|_| highlight.is_none())
            .map(|start| now().saturating_sub(start));
        let (class, state) = match (highlight, status, start) {
            (Some(outcome), ..) => (outcome.class(), describe_outcome(outcome)),
            (_, None, _) => ("", ""),
            (_, _, None) => ("idle", "Parado"),
            _ => ("running", "Processando"),
        };
        let note = highlight.map(Outcome::note).or(elapsed.map(clock));
        self.note.set_visible(note.is_some());
        self.note.set_text(&note.unwrap_or_default());
        self.icon
            .set_text(highlight.map_or("", |outcome| outcome.symbol()));
        set_state(&self.row, class);
        let reading = agent.and_then(|agent| agent.context()?.reading);
        let context = describe_context(reading);
        self.context.set_visible(agent.is_some());
        self.context.set_text(&context);
        if reading.is_some_and(Reading::is_high) {
            self.context.add_css_class(HIGH);
        } else {
            self.context.remove_css_class(HIGH);
        }
        if agent.is_some() {
            self.row.add_css_class(AGENT);
        } else {
            self.row.remove_css_class(AGENT);
        }
        self.icon
            .update_property(&[accessible::Property::Label(state)]);
        let description = match agent {
            Some(_) => format!("Claude. {state}. {context}"),
            None => state.to_owned(),
        };
        self.row
            .update_property(&[accessible::Property::Description(&description)]);
        let below = match agent {
            Some(agent) => Some(format!("{}\n{context}", describe_agent(agent))),
            None => tooltip(status),
        };
        let unseen = highlight.filter(|outcome| *outcome != Outcome::Waiting);
        let result = unseen.map(|_| format!("{state}, não vista"));
        let lines: Vec<String> = result.into_iter().chain(below).collect();
        let tooltip = (!lines.is_empty()).then(|| lines.join("\n"));
        self.row.set_tooltip_text(tooltip.as_deref());
        elapsed.map(until_next_second)
    }
}

fn describe_outcome(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Waiting => "Esperando você",
        Outcome::Done => "Tarefa concluída",
        Outcome::Failed(_) => "Tarefa com erro",
    }
}

fn describe_context(reading: Option<Reading>) -> String {
    match reading {
        None => "Claude · sem leitura".into(),
        Some(reading) if reading.is_high() => format!("contexto alto · {}%", reading.percent),
        Some(reading) => format!("Claude · {}%", reading.percent),
    }
}

fn describe_agent(agent: &Agent) -> String {
    let state = match (agent.waiting, agent.turn) {
        (Some(_), _) => "esperando você",
        (None, Some(_)) => "processando",
        (None, None) => "parado",
    };
    format!("Claude {state}")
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
