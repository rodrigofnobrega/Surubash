//! Notificação e destaque dos terminais cuja tarefa longa ou turno do Claude terminou, e
//! dos agentes que esperam a pessoa.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};

use super::{Terminal, Window};
use crate::agent::{self, Agent};
use crate::alert::{self, Change, Outcome, Tracker};
use crate::session;
use crate::status::{self, Finished, Status, clock};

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

    /// Chamada quando o shell ou o Claude grava o estado, antes de atualizar a linha.
    pub(super) fn check_alert(&self, id: &str) {
        let Some(terminal) = self.find(id) else {
            return;
        };
        let dir = session::data_dir();
        let in_focus = self.is_in_focus(id);
        self.check_waiting(&terminal, in_focus);
        let key = alert::agent_key(id);
        let mut all = self.alerts.borrow_mut();
        let alerts = all.entry(id.to_owned()).or_default();
        let sources = [
            (&mut alerts.shell, id, status::last_long(&dir, id)),
            (&mut alerts.agent, &key, agent::last_long(&dir, id)),
        ];
        let changes = sources.map(|(tracker, key, task)| {
            let change = tracker.update(task?, in_focus, |task| alert::is_seen(&dir, key, task));
            if change == Some(Change::Seen) {
                save_seen(tracker, key);
            }
            change
        });
        drop(all);
        if changes.iter().all(Option::is_none) {
            return;
        }
        for change in changes.into_iter().flatten() {
            if let Change::Notify(task, outcome) = change {
                let (title, body) = describe(&terminal.label.text(), &task, outcome);
                self.notify(id, &title, &body);
            }
        }
        self.update_headers();
    }

    /// Avisa assim que o Claude passa a esperar a pessoa, seja qual for a duração. Ao
    /// reabrir o programa, só há o destaque.
    fn check_waiting(&self, terminal: &Terminal, in_focus: bool) {
        let id = &terminal.id;
        let waiting = Self::agent(terminal).and_then(|agent| agent.waiting);
        let mut all = self.alerts.borrow_mut();
        let alerts = all.entry(id.clone()).or_default();
        let before = alerts.waiting.replace(waiting);
        drop(all);
        if before == Some(waiting) {
            return;
        }
        if before.flatten().is_some() {
            self.withdraw(id);
        }
        if before.is_some() && waiting.is_some() && !in_focus {
            let title = format!("{}: Claude", terminal.label.text());
            self.notify(id, &title, "Esperando a sua resposta");
        }
        self.update_headers();
    }

    /// O Claude aberto agora no terminal.
    pub(super) fn agent(terminal: &Terminal) -> Option<Agent> {
        let dir = session::data_dir();
        let status = Status::read(&dir, &terminal.id);
        Agent::read(&dir, &terminal.id, status.as_ref())
    }

    pub(super) fn highlight(&self, id: &str) -> Option<Outcome> {
        let all = self.alerts.borrow();
        let alerts = all.get(id)?;
        let waiting = alerts.waiting.flatten().map(|_| Outcome::Waiting);
        let ended = [alerts.shell.highlight(), alerts.agent.highlight()];
        let outcomes: Vec<_> = waiting
            .into_iter()
            .chain(ended.into_iter().flatten())
            .collect();
        alert::summary(&outcomes).map(|(outcome, _)| outcome)
    }

    /// Tira o destaque do terminal selecionado, se a pessoa o tem à vista. O de quem
    /// espera uma resposta só sai com ela.
    pub(super) fn see_selected(self: &Rc<Self>) {
        if !self.used.get() || !self.window.is_active() {
            return;
        }
        let Some(Terminal { id, .. }) = self.selected() else {
            return;
        };
        let mut all = self.alerts.borrow_mut();
        let Some(alerts) = all.get_mut(&id) else {
            return;
        };
        let is_waiting = alerts.waiting.flatten().is_some();
        let mut was_highlighted = false;
        for (tracker, key) in [
            (&mut alerts.shell, id.clone()),
            (&mut alerts.agent, alert::agent_key(&id)),
        ] {
            if tracker.open() {
                was_highlighted = true;
                save_seen(tracker, &key);
            }
        }
        drop(all);
        if was_highlighted || is_waiting {
            self.withdraw(&id);
        }
        if was_highlighted {
            self.update_status(&id);
            self.update_headers();
        }
    }

    pub(super) fn forget_alert(&self, id: &str) {
        self.alerts.borrow_mut().remove(id);
        self.withdraw(id);
    }

    fn notify(&self, id: &str, title: &str, body: &str) {
        let Some(app) = self.window.application() else {
            return;
        };
        let notification = gio::Notification::new(title);
        notification.set_body(Some(body));
        let target = id.to_variant();
        notification.set_default_action_and_target_value(&format!("app.{OPEN}"), Some(&target));
        app.send_notification(Some(id), &notification);
    }

    fn withdraw(&self, id: &str) {
        if let Some(app) = self.window.application() {
            app.withdraw_notification(id);
        }
    }
}

fn save_seen(tracker: &Tracker, key: &str) {
    if let Err(error) = tracker.save_seen(&session::data_dir(), key) {
        eprintln!("Não foi possível gravar que o aviso foi visto: {error}");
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
        Outcome::Failed(code) => format!("Erro {code} após {time}"),
        _ => format!("Concluído em {time}"),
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
