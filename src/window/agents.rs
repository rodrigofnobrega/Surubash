//! O que a janela faz pelos agentes: perceber respostas e retomar conversas.

use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{gdk, glib};

use super::{Terminal, Window};
use crate::agent;
use crate::session;
use crate::status::Status;

impl Window {
    /// Enter e os números respondem a um pedido de permissão. As setas só navegam, e
    /// recusar tem um hook próprio.
    pub(super) fn connect_answers(self: &Rc<Self>, terminal: &Terminal) {
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let (ui, id) = (Rc::downgrade(self), terminal.id.clone());
        keys.connect_key_pressed(move |_, key, _, _| {
            let is_answer = matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
                || key
                    .to_unicode()
                    .is_some_and(|char| ('1'..='9').contains(&char));
            if let Some(ui) = ui.upgrade().filter(|ui| is_answer && ui.is_waiting(&id)) {
                if let Err(error) = agent::answer(&session::data_dir(), &id) {
                    eprintln!("Não foi possível gravar a resposta ao Claude: {error}");
                }
                ui.update_status(&id);
            }
            glib::Propagation::Proceed
        });
        terminal.view.add_controller(keys);
    }

    fn is_waiting(&self, id: &str) -> bool {
        let alerts = self.alerts.borrow();
        alerts
            .get(id)
            .is_some_and(|alerts| alerts.waiting.flatten().is_some())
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
