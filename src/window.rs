mod agents;
mod alerts;
mod groups;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{accessible, gdk, gio, glib, pango};
use vte4::prelude::*;

use self::groups::Header;
use crate::agent::{self, Agent};
use crate::alert::Tracker;
use crate::details::Details;
use crate::indicator::Indicator;
use crate::layout::{Item, Layout, Place};
use crate::restore;
use crate::session;
use crate::skills_panel;
use crate::state::{SavedTerminal, State, default_name};
use crate::status::{self, Status};
use crate::zoom::Zoom;

const EMPTY_PAGE: &str = "vazio";
const MOVE_UP: &str = "<Control><Shift>Page_Up";
const MOVE_DOWN: &str = "<Control><Shift>Page_Down";
/// Rolagem do touchpad, em pixels, que equivale a um clique da roda.
const PIXELS_PER_STEP: f64 = 30.0;

/// O `id` identifica a sessão no tmux e nos arquivos. O nome é texto livre: vive
/// no rótulo e é copiado para o disco por `Window::save`.
#[derive(Clone)]
struct Terminal {
    id: String,
    row: gtk4::ListBoxRow,
    label: gtk4::Label,
    indicator: Indicator,
    view: vte4::Terminal,
}

impl Terminal {
    fn saved(&self) -> SavedTerminal {
        SavedTerminal {
            id: self.id.clone(),
            name: self.label.text().into(),
        }
    }
}

/// Avisos de um terminal: das tarefas do shell e dos turnos do Claude.
#[derive(Default)]
struct Alerts {
    shell: Tracker,
    agent: Tracker,
    /// Desde quando o Claude espera a pessoa. `None` antes da primeira leitura.
    waiting: Option<Option<Duration>>,
}

struct Window {
    window: gtk4::ApplicationWindow,
    list: gtk4::ListBox,
    pages: gtk4::Stack,
    details: Details,
    new_group: gtk4::Button,
    /// Pai dos dois popovers. Se fosse a linha, ela ficaria com o foco e o realce
    /// de ponteiro depois de o popover fechar.
    sidebar: gtk4::Box,
    menu: gtk4::PopoverMenu,
    renaming: gtk4::Popover,
    /// Sem ordem definida: quem a define é `layout`.
    terminals: RefCell<Vec<Terminal>>,
    headers: RefCell<Vec<Header>>,
    /// Ordem e grupos. As linhas da lista a seguem, em `arrange`.
    layout: RefCell<Layout>,
    /// Ver `State::lost`.
    lost: RefCell<Vec<SavedTerminal>>,
    /// Avisam quando um shell ou um agente grava o estado. Param se saírem da memória.
    monitors: Vec<gio::FileMonitor>,
    /// O temporizador dos cronômetros está ligado.
    ticking: Cell<bool>,
    alerts: RefCell<HashMap<String, Alerts>>,
    /// Alguém já teclou ou clicou nesta janela.
    used: Cell<bool>,
    /// Vale para todos os terminais.
    zoom: Cell<Zoom>,
}

pub fn open(app: &gtk4::Application) {
    if let Some(window) = app.active_window() {
        window.present();
        return;
    }
    if glib::find_program_in_path("tmux").is_none() {
        open_without_tmux(app);
        return;
    }

    let ui = Rc::new(Window::build(app));
    ui.connect_actions(app);
    ui.connect_list();
    ui.connect_groups();
    ui.connect_status();
    ui.connect_alerts(app);

    let dir = session::data_dir();
    let (mut state, unreadable) = State::load(&dir);
    let live = session::list(session::SOCKET).unwrap_or_default();
    for ended in state.reconcile(&live, |id| restore::has_ended(&dir, id)) {
        session::forget(&dir, &ended.id);
    }
    let missing = |terminal: &&SavedTerminal| !live.contains(&terminal.id);
    for terminal in state.terminals.iter().filter(missing) {
        if let Err(error) = restore::prepare(&dir, &terminal.id) {
            eprintln!("Não foi possível ler o histórico salvo: {error}");
        }
    }
    ui.zoom.set(state.zoom);
    ui.lost.replace(state.lost);
    ui.layout.replace(state.layout.clone());
    for group in state.layout.groups() {
        ui.add_header(group);
    }
    for terminal in &state.terminals {
        ui.add(&terminal.id, &terminal.name);
    }
    if state.terminals.is_empty() {
        ui.add_new(None);
    } else {
        ui.arrange();
        ui.save();
    }
    ui.window.present();
    let order = ui.order();
    let visible = order.iter().find(|(_, visible)| *visible);
    if let Some((terminal, _)) = visible.or(order.first()) {
        ui.show(terminal);
    }
    if let Some(copy) = unreadable {
        ui.warn_unreadable(&copy);
    }
}

impl Window {
    fn build(app: &gtk4::Application) -> Self {
        let title = gtk4::Label::builder()
            .label("Terminais")
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["heading"])
            .build();
        let new = icon_button("list-add-symbolic", "Novo terminal (Ctrl+Shift+T)");
        new.set_action_name(Some("win.new"));
        let new_group = icon_button("folder-new-symbolic", "Novo grupo (Ctrl+Shift+G)");
        new_group.set_action_name(Some("win.new-group"));
        let skills = icon_button(
            "application-x-addon-symbolic",
            "Skills e plugins do Claude (Ctrl+Shift+K)",
        );
        skills.set_action_name(Some("win.skills"));
        let header = gtk4::Box::builder()
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(12)
            .margin_end(6)
            .build();
        header.append(&title);
        header.append(&new_group);
        header.append(&skills);
        header.append(&new);

        let list = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::Browse)
            .css_classes(["navigation-sidebar"])
            .build();
        list.update_property(&[accessible::Property::Label("Terminais")]);
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&list)
            .build();
        let sidebar = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .width_request(160)
            .build();
        sidebar.append(&header);
        sidebar.append(&scroll);
        let details = Details::new();
        sidebar.append(&details.area);

        let menu = gtk4::PopoverMenu::from_model(gio::MenuModel::NONE);
        menu.set_has_arrow(false);
        menu.set_halign(gtk4::Align::Start);
        menu.set_parent(&sidebar);
        let renaming = gtk4::Popover::new();
        renaming.set_parent(&sidebar);

        let pages = gtk4::Stack::new();
        pages.add_named(&empty_page(), Some(EMPTY_PAGE));
        let paned = gtk4::Paned::builder()
            .start_child(&sidebar)
            .end_child(&pages)
            .resize_start_child(false)
            .shrink_start_child(false)
            .shrink_end_child(false)
            .position(220)
            .build();
        let window = gtk4::ApplicationWindow::builder()
            .application(app)
            .title("Surubash")
            .default_width(1000)
            .default_height(650)
            .child(&paned)
            .build();
        // O GTK exige soltar à mão um popover ligado com `set_parent`.
        let popovers = (menu.clone(), renaming.clone());
        window.connect_destroy(move |_| {
            popovers.0.unparent();
            popovers.1.unparent();
        });

        Self {
            window,
            list,
            pages,
            details,
            new_group,
            sidebar,
            menu,
            renaming,
            terminals: RefCell::default(),
            headers: RefCell::default(),
            layout: RefCell::default(),
            lost: RefCell::default(),
            monitors: [status::DIR, agent::DIR]
                .into_iter()
                .filter_map(monitor)
                .collect(),
            ticking: Cell::default(),
            alerts: RefCell::default(),
            used: Cell::default(),
            zoom: Cell::default(),
        }
    }

    /// Os atalhos evitam combinações usadas pelos shells e pelo Claude. A exceção é
    /// Ctrl+-, que alguns programas recebem como "desfazer": vale o costume dos outros
    /// terminais, e Ctrl+Shift+- (Ctrl+_) continua chegando a eles. Com o foco no
    /// cabeçalho de um grupo, os três primeiros valem para o grupo.
    fn connect_actions(self: &Rc<Self>, app: &gtk4::Application) {
        type Action = fn(&Rc<Window>);
        let actions: [(&str, &[&str], Action); 13] = [
            ("new", &["<Control><Shift>t"], |ui| {
                ui.add_new(ui.focused_group().as_deref());
            }),
            ("rename", &["<Control><Shift>r"], |ui| {
                if let Some(group) = ui.focused_group() {
                    ui.rename_group(&group);
                } else if let Some(terminal) = ui.selected() {
                    ui.rename(&terminal);
                }
            }),
            ("close", &["<Control><Shift>w"], |ui| {
                if let Some(group) = ui.focused_group() {
                    ui.request_delete(&group, &[]);
                } else if let Some(terminal) = ui.selected() {
                    ui.request_close(&terminal);
                }
            }),
            ("next", &["<Control>Tab"], |ui| ui.step(true)),
            ("previous", &["<Control><Shift>Tab"], |ui| ui.step(false)),
            ("new-group", &["<Control><Shift>g"], |ui| ui.new_group()),
            ("sidebar", &["<Control><Shift>l"], |ui| ui.focus_sidebar()),
            ("move-up", &[MOVE_UP], |ui| ui.move_by(false)),
            ("move-down", &[MOVE_DOWN], |ui| ui.move_by(true)),
            ("skills", &["<Control><Shift>k"], |ui| ui.open_skills()),
            (
                "zoom-in",
                &["<Control>plus", "<Control>equal", "<Control>KP_Add"],
                |ui| ui.set_zoom(ui.zoom.get().step(1)),
            ),
            (
                "zoom-out",
                &["<Control>minus", "<Control>KP_Subtract"],
                |ui| ui.set_zoom(ui.zoom.get().step(-1)),
            ),
            ("zoom-reset", &["<Control>0", "<Control>KP_0"], |ui| {
                ui.set_zoom(Zoom::default());
            }),
        ];
        for (name, accels, run) in actions {
            let action = gio::SimpleAction::new(name, None);
            let ui = self.clone();
            action.connect_activate(move |_, _| run(&ui));
            self.window.add_action(&action);
            app.set_accels_for_action(&format!("win.{name}"), accels);
        }
    }

    fn set_zoom(&self, zoom: Zoom) {
        if self.zoom.replace(zoom) == zoom {
            return;
        }
        for terminal in self.terminals.borrow().iter() {
            terminal.view.set_font_scale(zoom.scale());
        }
        self.save();
    }

    /// Ctrl com a roda muda o tamanho da letra, antes que o VTE receba o evento.
    fn connect_zoom(self: &Rc<Self>, view: &vte4::Terminal) {
        let scroll = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
        scroll.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let ui = self.clone();
        // O touchpad e as rodas de alta resolução enviam frações de um passo.
        let pending = Cell::new(0.0);
        scroll.connect_scroll(move |scroll, _, dy| {
            let modifiers = scroll.current_event_state();
            if !modifiers.contains(gdk::ModifierType::CONTROL_MASK) {
                pending.set(0.0);
                return glib::Propagation::Proceed;
            }
            let unit = match scroll.unit() {
                gdk::ScrollUnit::Surface => PIXELS_PER_STEP,
                _ => 1.0,
            };
            let total = pending.get() + dy / unit;
            pending.set(total.fract());
            ui.set_zoom(ui.zoom.get().step(-total.trunc() as i32));
            glib::Propagation::Stop
        });
        view.add_controller(scroll);
    }

    fn connect_list(self: &Rc<Self>) {
        let ui = self.clone();
        self.list.connect_row_selected(move |_, _| {
            let page = ui.selected().map(|terminal| terminal.id);
            match &page {
                Some(id) => _ = ui.refresh(id),
                None => ui.details.show(None),
            }
            ui.pages
                .set_visible_child_name(page.as_deref().unwrap_or(EMPTY_PAGE));
            ui.update_headers();
            ui.see_selected();
            ui.resume_selected();
        });
        let ui = self.clone();
        self.list.connect_row_activated(move |_, row| {
            let id = row.widget_name();
            if let Some(terminal) = ui.find(&id) {
                ui.show(&terminal);
                return;
            }
            // Pelo teclado, `connect_keys` trata o cabeçalho antes e mantém o foco nele.
            ui.toggle(&id);
            ui.focus_selected();
        });

        let click = gtk4::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        let ui = self.clone();
        click.connect_pressed(move |_, _, x, y| {
            let Some(row) = ui.list.row_at_y(y as i32) else {
                return;
            };
            let origin = gtk4::graphene::Point::new(x as f32, y as f32);
            let point = ui.list.compute_point(&ui.sidebar, &origin);
            let point = point.map(|point| (point.x().into(), point.y().into()));
            ui.open_menu(&row, point);
        });
        self.list.add_controller(click);
        for popover in [self.menu.upcast_ref(), &self.renaming] {
            let ui = self.clone();
            popover.connect_closed(move |_| ui.focus_selected());
        }
    }

    fn connect_status(self: &Rc<Self>) {
        for monitor in &self.monitors {
            let ui = Rc::downgrade(self);
            monitor.connect_changed(move |_, file, _, event| {
                // Antes do fim da gravação, o arquivo pode estar vazio.
                if event != gio::FileMonitorEvent::ChangesDoneHint {
                    return;
                }
                if let (Some(ui), Some(name)) = (ui.upgrade(), file.basename()) {
                    ui.update_status(&name.to_string_lossy());
                    ui.resume_selected();
                }
            });
        }
    }

    fn update_status(self: &Rc<Self>, id: &str) {
        self.check_alert(id);
        let next = self.refresh(id);
        if let Some(delay) = next.filter(|_| !self.ticking.replace(true)) {
            self.schedule_tick(delay);
        }
    }

    /// Relê o estado do disco e atualiza a linha do terminal. Devolve quanto falta
    /// para o cronômetro mudar, se houver um.
    fn refresh(&self, id: &str) -> Option<Duration> {
        let dir = session::data_dir();
        let status = Status::read(&dir, id);
        let agent = Agent::read(&dir, id, status.as_ref());
        let indicator = self.find(id)?.indicator;
        if self.selected().is_some_and(|terminal| terminal.id == id) {
            self.details.show(agent.as_ref());
        }
        indicator.show(status.as_ref(), agent.as_ref(), self.highlight(id))
    }

    /// Só há temporizador enquanto algum terminal processa.
    fn schedule_tick(self: &Rc<Self>, delay: Duration) {
        let ui = Rc::downgrade(self);
        glib::timeout_add_local_once(delay, move || {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            let processing = ui.processing();
            let next = processing.iter().filter_map(|id| ui.refresh(id)).min();
            match next {
                Some(delay) => ui.schedule_tick(delay),
                None => ui.ticking.set(false),
            }
        });
    }

    fn processing(&self) -> Vec<String> {
        let terminals = self.terminals.borrow();
        let processing = terminals
            .iter()
            .filter(|item| item.indicator.is_processing());
        processing.map(|item| item.id.clone()).collect()
    }

    fn focus_selected(&self) {
        if let Some(terminal) = self.selected() {
            terminal.view.grab_focus();
        }
    }

    fn open_skills(self: &Rc<Self>) {
        let terminal = self.selected().map(|terminal| terminal.id);
        let ui = self.clone();
        skills_panel::open(&self.window, terminal).connect_destroy(move |_| ui.focus_selected());
    }

    /// Sem grupo, o terminal fica solto no fim da barra lateral.
    fn add_new(self: &Rc<Self>, group: Option<&str>) {
        let name = default_name(self.terminals.borrow().iter().map(|item| item.label.text()));
        let id = glib::uuid_string_random();
        let place = group.map_or(Place::End, |group| Place::Into(group.to_owned()));
        let item = Item::Terminal(id.to_string());
        self.layout.borrow_mut().insert(item, &place);
        self.add(&id, &name);
        if let Some(terminal) = self.find(&id) {
            self.show(&terminal);
        }
        match group {
            Some(group) => self.set_collapsed(group, false),
            None => {
                self.arrange();
                self.save();
            }
        }
    }

    /// O lugar na lista vem de `layout`, que já precisa ter o `id`.
    fn add(self: &Rc<Self>, id: &str, name: &str) {
        let label = gtk4::Label::builder()
            .label(name)
            .xalign(0.0)
            .hexpand(true)
            .single_line_mode(true)
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes(["name"])
            .build();
        let close = icon_button("window-close-symbolic", "Fechar terminal");
        let content = gtk4::Box::builder().spacing(8).build();
        let row = gtk4::ListBoxRow::builder()
            .name(id)
            .child(&content)
            .css_classes(["terminal"])
            .build();
        // Sem isto, o leitor de tela trocaria o nome pela dica, que mostra o estado.
        row.update_relation(&[accessible::Relation::LabelledBy(&[label.upcast_ref()])]);
        let indicator = Indicator::new(&row);
        content.append(&indicator.icon);
        let names = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .valign(gtk4::Align::Center)
            .build();
        names.append(&label);
        names.append(&indicator.context);
        content.append(&names);
        content.append(&indicator.note);
        content.append(&close);
        groups::make_draggable(&row, &label);

        let terminal = Terminal {
            id: id.to_owned(),
            row,
            label,
            indicator,
            view: crate::new_terminal(id),
        };
        // Só o `id` vai para os sinais: guardar o terminal criaria um ciclo de
        // referências, e ele nunca sairia da memória depois de fechado.
        let (ui, target) = (self.clone(), id.to_owned());
        close.connect_clicked(move |_| {
            if let Some(terminal) = ui.find(&target) {
                ui.request_close(&terminal);
            }
        });
        let (ui, id) = (self.clone(), id.to_owned());
        terminal.view.connect_child_exited(move |_, _| {
            let dir = session::data_dir();
            if restore::has_ended(&dir, &id) {
                session::forget(&dir, &id);
            } else if let Some(terminal) = ui.find(&id) {
                ui.lost.borrow_mut().push(terminal.saved());
            }
            ui.remove(&id);
        });

        terminal.view.set_font_scale(self.zoom.get().scale());
        self.connect_zoom(&terminal.view);
        self.connect_answers(&terminal);
        self.pages.add_named(&terminal.view, Some(&terminal.id));
        self.terminals.borrow_mut().push(terminal.clone());
        self.list.append(&terminal.row);
        self.update_status(&terminal.id);
    }

    fn save(&self) {
        let layout = self.layout.borrow().clone();
        // Os terminais avisam em qualquer ordem que o servidor sumiu.
        let mut lost = self.lost.borrow().clone();
        lost.sort_by_key(|item| layout.ids().position(|id| id == item.id));
        let state = State {
            terminals: self.order().iter().map(|(item, _)| item.saved()).collect(),
            lost,
            layout,
            zoom: self.zoom.get(),
        };
        if let Err(error) = state.save(&session::data_dir()) {
            eprintln!("Não foi possível salvar a organização dos terminais: {error}");
        }
    }

    fn warn_unreadable(&self, copy: &Path) {
        gtk4::AlertDialog::builder()
            .modal(true)
            .message("Não foi possível ler os nomes e a ordem dos terminais")
            .detail(format!(
                "Os terminais abertos continuam aqui, com nomes padrão. O arquivo ilegível foi guardado em {}.",
                copy.display()
            ))
            .buttons(["Fechar"])
            .build()
            .show(Some(&self.window));
    }

    fn find(&self, id: &str) -> Option<Terminal> {
        let terminals = self.terminals.borrow();
        terminals.iter().find(|item| item.id == id).cloned()
    }

    fn selected(&self) -> Option<Terminal> {
        self.find(&self.list.selected_row()?.widget_name())
    }

    /// Seleciona o terminal e põe o foco nele.
    fn show(&self, terminal: &Terminal) {
        self.list.select_row(Some(&terminal.row));
        terminal.view.grab_focus();
    }

    /// Passa pelos terminais visíveis, em círculo. Os de grupos recolhidos são pulados.
    fn step(&self, forward: bool) {
        let (Some(selected), mut order) = (self.selected(), self.order()) else {
            return;
        };
        if !forward {
            order.reverse();
        }
        let index = order.iter().position(|(item, _)| item.id == selected.id);
        order.rotate_left(index.unwrap_or_default());
        if let Some((next, _)) = order.iter().skip(1).find(|(_, visible)| *visible) {
            self.show(next);
        }
    }

    fn rename(self: &Rc<Self>, terminal: &Terminal) {
        let (label, name) = (terminal.label.clone(), terminal.label.text());
        self.ask_name(&terminal.row, &name, "Nome do terminal", move |_, name| {
            label.set_text(name);
        });
    }

    /// Pede um nome ao lado de `anchor`. Um nome vazio equivale a desistir.
    fn ask_name(
        self: &Rc<Self>,
        anchor: &impl IsA<gtk4::Widget>,
        current: &str,
        description: &str,
        apply: impl Fn(&Rc<Self>, &str) + 'static,
    ) {
        let entry = gtk4::Entry::builder()
            .text(current)
            .placeholder_text(description)
            .width_chars(25)
            .truncate_multiline(true)
            .build();
        entry.update_property(&[accessible::Property::Label(description)]);
        let ui = Rc::downgrade(self);
        entry.connect_activate(move |entry| {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            let name = entry.text();
            if !name.trim().is_empty() {
                apply(&ui, name.trim());
                ui.save();
            }
            ui.renaming.popdown();
        });
        self.renaming.set_child(Some(&entry));
        self.renaming.set_pointing_to(Some(&self.area_of(anchor)));
        self.renaming.popup();
        entry.grab_focus();
    }

    fn area_of(&self, widget: &impl IsA<gtk4::Widget>) -> gdk::Rectangle {
        let area = widget.compute_bounds(&self.sidebar);
        let area = area.unwrap_or_else(gtk4::graphene::Rect::zero);
        let (x, y) = (area.x() as i32, area.y() as i32);
        gdk::Rectangle::new(x, y, area.width() as i32, area.height() as i32)
    }

    fn request_close(self: &Rc<Self>, terminal: &Terminal) {
        let detail = match Self::agent(terminal) {
            Some(agent) if agent.is_busy() => {
                "O Claude está no meio de um turno neste terminal. Ele será encerrado."
            }
            Some(_) => "O Claude está aberto neste terminal. Ele será encerrado.",
            None if Self::is_busy(terminal) => {
                "Há um comando em execução neste terminal. Ele será encerrado."
            }
            None => return self.close(terminal),
        };
        let dialog = gtk4::AlertDialog::builder()
            .modal(true)
            .message(format!("Fechar “{}”?", terminal.label.text()))
            .detail(detail)
            .buttons(["Cancelar", "Fechar terminal"])
            .cancel_button(0)
            .default_button(0)
            .build();
        let (ui, terminal) = (self.clone(), terminal.clone());
        dialog.choose(Some(&self.window), gio::Cancellable::NONE, move |answer| {
            if answer == Ok(1) {
                ui.close(&terminal);
            }
        });
    }

    /// A linha sai sem esperar o cliente do tmux, para que um grupo possa ser apagado
    /// logo depois dos terminais dele.
    fn close(&self, terminal: &Terminal) {
        // Um terminal que não chegou a abrir não tem processo para terminar.
        if terminal.view.pty().is_some()
            && let Err(error) = session::close(session::SOCKET, &terminal.id)
        {
            crate::show_error(&terminal.view, &error.to_string());
            return;
        }
        session::forget(&session::data_dir(), &terminal.id);
        self.remove(&terminal.id);
    }

    /// Um terminal em `lost` some da lista, mas o lugar dele continua em `layout`.
    fn remove(&self, id: &str) {
        let order = self.order();
        let Some(index) = order.iter().position(|(item, _)| item.id == id) else {
            return;
        };
        let was_selected = self.selected().is_some_and(|item| item.id == id);
        if self.lost.borrow().iter().all(|item| item.id != id) {
            self.layout.borrow_mut().remove_terminal(id);
        }
        self.terminals.borrow_mut().retain(|item| item.id != id);
        self.forget_alert(id);
        let (terminal, _) = &order[index];
        self.list.remove(&terminal.row);
        self.pages.remove(&terminal.view);
        self.arrange();
        self.save();
        if was_selected {
            self.renaming.popdown();
            let mut near = order[index + 1..].iter().chain(order[..index].iter().rev());
            let visible = near.clone().find(|(_, visible)| *visible);
            if let Some((next, _)) = visible.or_else(|| near.next()) {
                self.show(next);
            }
        }
    }
}

fn monitor(sub: &str) -> Option<gio::FileMonitor> {
    let dir = gio::File::for_path(session::data_dir().join(sub));
    dir.monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        .inspect_err(|error| eprintln!("Não foi possível acompanhar os terminais: {error}"))
        .ok()
}

pub fn icon_button(icon: &str, description: &str) -> gtk4::Button {
    let button = gtk4::Button::builder()
        .icon_name(icon)
        .tooltip_text(description)
        .has_frame(false)
        .focus_on_click(false)
        .valign(gtk4::Align::Center)
        .build();
    button.update_property(&[accessible::Property::Label(description)]);
    button
}

fn empty_page() -> gtk4::Box {
    let hint = "Abra um com Ctrl+Shift+T. Ele continua vivo mesmo com o programa fechado.";
    let (page, new) = message_page("Nenhum terminal aberto", hint, "Novo terminal");
    new.set_action_name(Some("win.new"));
    page
}

/// Sem o tmux, nenhum terminal abre, e a organização salva não pode ser conferida.
fn open_without_tmux(app: &gtk4::Application) {
    let hint = "O Surubash usa o tmux para manter os terminais vivos.\nInstale-o e tente de novo. No Arch Linux:";
    let (page, retry) = message_page("O tmux não está instalado", hint, "Tentar de novo");
    let command = gtk4::Label::builder()
        .label("sudo pacman -S tmux")
        .selectable(true)
        .css_classes(["monospace"])
        .build();
    page.insert_child_after(&command, retry.prev_sibling().as_ref());
    let window = gtk4::ApplicationWindow::builder()
        .application(app)
        .title("Surubash")
        .default_width(560)
        .default_height(340)
        .child(&page)
        .build();
    let (app, target) = (app.clone(), window.downgrade());
    retry.connect_clicked(move |_| {
        if let Some(window) = target.upgrade() {
            window.destroy();
        }
        open(&app);
    });
    retry.grab_focus();
    window.present();
}

/// Título, uma frase e o botão principal, no centro da janela.
fn message_page(title: &str, hint: &str, action: &str) -> (gtk4::Box, gtk4::Button) {
    let page = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Center)
        .css_classes(["empty"])
        .build();
    let tile = gtk4::Box::builder()
        .halign(gtk4::Align::Center)
        .css_classes(["tile"])
        .build();
    page.append(&tile);
    let title = gtk4::Label::builder()
        .label(title)
        .css_classes(["title"])
        .build();
    page.append(&title);
    let hint = gtk4::Label::builder()
        .label(hint)
        .wrap(true)
        .justify(gtk4::Justification::Center)
        .css_classes(["dim-label"])
        .build();
    page.append(&hint);
    let button = gtk4::Button::builder()
        .label(action)
        .halign(gtk4::Align::Center)
        .css_classes(["suggested-action"])
        .build();
    page.append(&button);
    (page, button)
}
