//! O que a janela faz pelos agentes: perceber respostas e retomar conversas.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{gdk, glib};
use vte4::prelude::*;

use super::{Terminal, Window};
use crate::agent;
use crate::session;
use crate::status::Status;

/// Começo do título que o Claude 2.1.356 dá ao terminal, parado ou esperando a pessoa.
const IDLE: [char; 1] = ['✳'];
/// O mesmo, enquanto trabalha. Os dois se alternam.
const WORKING: [char; 2] = ['◐', '◑'];

impl Window {
    /// Enter e os números respondem a um pedido de permissão, mas o Claude ignora os que
    /// chegam logo que a pergunta abre. Por isso, a resposta só vale quando o título do
    /// terminal passa de parado para trabalhando. Sem isso, continua esperando.
    pub(super) fn connect_answers(self: &Rc<Self>, terminal: &Terminal) {
        // Início da espera em que a tecla foi digitada.
        let answered = Rc::new(Cell::new(None));
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let (ui, id, wait) = (Rc::downgrade(self), terminal.id.clone(), answered.clone());
        let view = terminal.view.downgrade();
        keys.connect_key_pressed(move |_, key, _, _| {
            let is_answer = matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
                || key
                    .to_unicode()
                    .is_some_and(|char| ('1'..='9').contains(&char));
            if is_answer
                && let (Some(ui), Some(view)) = (ui.upgrade(), view.upgrade())
                && title_starts_with(&view, &IDLE)
            {
                wait.set(ui.waiting_since(&id));
            }
            glib::Propagation::Proceed
        });
        terminal.view.add_controller(keys);

        let (ui, id) = (Rc::downgrade(self), terminal.id.clone());
        terminal.view.connect_window_title_changed(move |view| {
            if answered.get().is_none() || !title_starts_with(view, &WORKING) {
                return;
            }
            let (Some(ui), Some(since)) = (ui.upgrade(), answered.take()) else {
                return;
            };
            if let Err(error) = agent::answer(&session::data_dir(), &id, since) {
                eprintln!("Não foi possível gravar a resposta ao Claude: {error}");
            }
            ui.update_status(&id);
        });
    }

    fn waiting_since(&self, id: &str) -> Option<Duration> {
        self.alerts.borrow().get(id)?.waiting.flatten()
    }

    /// Retoma a conversa do terminal que está aberto, quando o shell dele chega ao prompt.
    /// Digitar o comando usa a função, os aliases e o ambiente do shell do usuário.
    pub(super) fn resume_selected(&self) {
        let Some(Terminal { id, .. }) = self.selected() else {
            return;
        };
        let dir = session::data_dir();
        let is_idle = Status::read(&dir, &id).is_some_and(|status| status.running.is_none());
        let Some(conversation) = is_idle.then(|| agent::take_resume(&dir, &id)).flatten() else {
            return;
        };
        let line = format!("claude --resume {conversation}");
        if let Err(error) = session::type_line(session::SOCKET, &id, &line) {
            eprintln!("Não foi possível retomar a conversa do Claude: {error}");
        }
    }
}

fn title_starts_with(view: &vte4::Terminal, symbols: &[char]) -> bool {
    view.window_title()
        .is_some_and(|title| title.starts_with(symbols))
}
