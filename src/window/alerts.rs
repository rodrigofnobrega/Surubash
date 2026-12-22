//! Notificação e destaque dos terminais cuja tarefa longa terminou.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};

use super::{Terminal, Window};
use crate::alert::{self, Change, Outcome};
use crate::session;
use crate::status::{self, Finished, clock};

const OPEN: &str = "open-terminal";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";

type Token = Rc<RefCell<Option<String>>>;

impl Window {
    pub(super) fn connect_alerts(self: &Rc<Self>, app: &gtk4::Application) {
        let ui = self.clone();
        self.window
            .connect_is_active_notify(move |_| ui.see_selected());
        // O programa escolhe sozinho o primeiro terminal que mostra. O destaque dele só
        // sai quando há alguém ali para ver.
        let input = gtk4::EventControllerLegacy::new();
        input.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let ui = self.clone();
        input.connect_event(move |_, event| {
            use gdk::EventType::{ButtonPress, KeyPress, TouchBegin};
            if matches!(event.event_type(), ButtonPress | KeyPress | TouchBegin)
                && !ui.used.replace(true)
            {
                ui.see_selected();
            }
            glib::Propagation::Proceed
        });
        self.window.add_controller(input);
        // Sem o programa aberto, ninguém responderia ao clique. O destaque fica.
        let ui = self.clone();
        self.window.connect_close_request(move |_| {
            for terminal in ui.terminals.borrow().iter() {
                ui.withdraw(&terminal.id);
            }
            glib::Propagation::Proceed
        });

        let (token, subscription) = activation_token(app);
        let action = gio::SimpleAction::new(OPEN, Some(glib::VariantTy::STRING));
        let ui = self.clone();
        action.connect_activate(move |_, id| {
            let _keep = &subscription;
            if let Some(token) = token.take() {
                ui.window.set_startup_id(&token);
            }
            ui.window.present();
            if let Some(terminal) = id.and_then(|id| ui.find(id.str()?)) {
                ui.open_alerted(&terminal);
            }
        });
        app.add_action(&action);
    }

    /// Tira da frente o que cobre o terminal. Para um diálogo, equivale a cancelar.
    fn open_alerted(self: &Rc<Self>, terminal: &Terminal) {
        for toplevel in gtk4::Window::list_toplevels() {
            if let Ok(dialog) = toplevel.downcast::<gtk4::Window>()
                && dialog.transient_for().as_ref() == Some(self.window.upcast_ref())
            {
                dialog.close();
            }
        }
        self.menu.popdown();
        self.renaming.popdown();
        self.used.set(true);
        self.show(terminal);
        self.see_selected();
    }

    /// Um diálogo ou o painel de skills deixa a janela inativa: com eles na frente,
    /// nenhum terminal está em foco.
    fn is_in_focus(&self, id: &str) -> bool {
        self.window.is_active() && self.selected().is_some_and(|terminal| terminal.id == id)
    }

    /// Chamada quando o shell grava o estado, antes de atualizar a linha.
    pub(super) fn check_alert(&self, id: &str) {
        let dir = session::data_dir();
        let (Some(terminal), Some(task)) = (self.find(id), status::last_long(&dir, id)) else {
            return;
        };
        let in_focus = self.is_in_focus(id);
        let mut alerts = self.alerts.borrow_mut();
        let tracker = alerts.entry(id.to_owned()).or_default();
        let change = tracker.update(task, in_focus, |task| alert::is_seen(&dir, id, task));
        drop(alerts);
        match change {
            None => return,
            Some(Change::Highlight) => {}
            Some(Change::Seen) => self.save_seen(id),
            Some(Change::Notify(task, outcome)) => self.notify(&terminal, &task, outcome),
        }
        self.update_headers();
    }

    pub(super) fn highlight(&self, id: &str) -> Option<Outcome> {
        self.alerts.borrow().get(id)?.highlight()
    }

    /// Tira o destaque do terminal selecionado, se a pessoa o tem à vista.
    pub(super) fn see_selected(self: &Rc<Self>) {
        if !self.used.get() || !self.window.is_active() {
            return;
        }
        let Some(Terminal { id, .. }) = self.selected() else {
            return;
        };
        let mut alerts = self.alerts.borrow_mut();
        let was_highlighted = alerts.get_mut(&id).is_some_and(|tracker| tracker.open());
        drop(alerts);
        if !was_highlighted {
            return;
        }
        self.save_seen(&id);
        self.withdraw(&id);
        self.update_status(&id);
        self.update_headers();
    }

    pub(super) fn forget_alert(&self, id: &str) {
        self.alerts.borrow_mut().remove(id);
        self.withdraw(id);
    }

    fn save_seen(&self, id: &str) {
        let alerts = self.alerts.borrow();
        let Some(tracker) = alerts.get(id) else {
            return;
        };
        if let Err(error) = tracker.save_seen(&session::data_dir(), id) {
            eprintln!("Não foi possível gravar que o aviso foi visto: {error}");
        }
    }

    fn notify(&self, terminal: &Terminal, task: &Finished, outcome: Outcome) {
        let Some(app) = self.window.application() else {
            return;
        };
        let (title, body) = describe(&terminal.label.text(), task, outcome);
        let notification = gio::Notification::new(&title);
        notification.set_body(Some(&body));
        let target = terminal.id.to_variant();
        notification.set_default_action_and_target_value(&format!("app.{OPEN}"), Some(&target));
        app.send_notification(Some(&terminal.id), &notification);
    }

    fn withdraw(&self, id: &str) {
        if let Some(app) = self.window.application() {
            app.withdraw_notification(id);
        }
    }
}

/// O nome e o comando ficam no título, que é sempre texto puro. No corpo, o KDE
/// interpretaria marcação, e o GIO não a escapa.
fn describe(name: &str, task: &Finished, outcome: Outcome) -> (String, String) {
    let title = match task.command.as_str() {
        "" => name.to_owned(),
        command => format!("{name}: {command}"),
    };
    let time = clock(task.duration());
    let body = match outcome {
        Outcome::Done => format!("Concluído em {time}"),
        Outcome::Failed(code) => format!("Erro {code} após {time}"),
    };
    (title, body)
}

/// No Wayland, só quem tem a autorização dada no clique pode vir para a frente. O GIO
/// não a repassa, então ela é guardada aqui. O sinal chega antes do da ação, e só
/// enquanto o segundo valor existir.
fn activation_token(app: &gtk4::Application) -> (Token, Option<gio::SignalSubscription>) {
    let token = Token::default();
    let received = token.clone();
    let subscription = app.dbus_connection().map(|connection| {
        connection.subscribe_to_signal(
            Some(NOTIFICATIONS),
            Some(NOTIFICATIONS),
            Some("ActivationToken"),
            Some("/org/freedesktop/Notifications"),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let Some((_, token)) = signal.parameters.get::<(u32, String)>() {
                    received.replace(Some(token));
                }
            },
        )
    });
    (token, subscription)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn notificacao_tem_nome_comando_duracao_e_resultado() {
        let mut task = Finished {
            start: Duration::from_secs(5),
            end: Duration::from_secs(88),
            code: 2,
            command: "make <b>&".into(),
        };
        let text = |task: &Finished, outcome| {
            let (title, body) = describe("api", task, outcome);
            format!("{title} | {body}")
        };
        assert_eq!(
            text(&task, Outcome::Failed(2)),
            "api: make <b>& | Erro 2 após 1:23"
        );
        task.command.clear();
        assert_eq!(text(&task, Outcome::Done), "api | Concluído em 1:23");
    }
}
