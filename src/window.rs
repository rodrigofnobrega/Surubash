use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{accessible, gdk, gio, glib, pango};
use vte4::prelude::*;

use crate::indicator::Indicator;
use crate::session;
use crate::skills_panel;
use crate::state::{SavedTerminal, State, default_name};
use crate::status::{self, Status};

const EMPTY_PAGE: &str = "vazio";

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

struct Window {
    window: gtk4::ApplicationWindow,
    list: gtk4::ListBox,
    pages: gtk4::Stack,
    /// Pai dos dois popovers. Se fosse a linha, ela ficaria com o foco e o realce
    /// de ponteiro depois de o popover fechar.
    sidebar: gtk4::Box,
    menu: gtk4::PopoverMenu,
    renaming: gtk4::Popover,
    /// Na ordem da barra lateral.
    terminals: RefCell<Vec<Terminal>>,
    /// Ver `State::lost`.
    lost: RefCell<Vec<SavedTerminal>>,
    /// Avisa quando um shell grava o estado. Para de avisar se sair da memória.
    monitor: Option<gio::FileMonitor>,
    /// O temporizador dos cronômetros está ligado.
    ticking: Cell<bool>,
}

pub fn open(app: &gtk4::Application) {
    if let Some(window) = app.active_window() {
        window.present();
        return;
    }

    let ui = Rc::new(Window::build(app));
    load_css(&ui.window);
    ui.connect_actions(app);
    ui.connect_list();
    ui.connect_status();

    let dir = session::data_dir();
    let (mut state, unreadable) = State::load(&dir);
    let live = session::list(session::SOCKET).unwrap_or_default();
    for ended in state.reconcile(&live) {
        session::forget(&dir, &ended.id);
    }
    ui.lost.replace(state.lost);
    for terminal in &state.terminals {
        ui.add(&terminal.id, &terminal.name);
    }
    if live.is_empty() {
        ui.add_new();
    }
    ui.save();
    ui.window.present();
    ui.show(0);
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

        let items = gio::Menu::new();
        items.append(Some("Renomear"), Some("win.rename"));
        items.append(Some("Fechar"), Some("win.close"));
        let menu = gtk4::PopoverMenu::from_model(Some(&items));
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
            sidebar,
            menu,
            renaming,
            terminals: RefCell::default(),
            lost: RefCell::default(),
            monitor: monitor_status(),
            ticking: Cell::default(),
        }
    }

    /// Os atalhos evitam combinações usadas pelos shells e pelo Claude.
    fn connect_actions(self: &Rc<Self>, app: &gtk4::Application) {
        type Action = fn(&Rc<Window>);
        let actions: [(&str, &str, Action); 6] = [
            ("new", "<Control><Shift>t", |ui| {
                ui.add_new();
                ui.save();
                ui.show(ui.terminals.borrow().len() - 1);
            }),
            ("rename", "<Control><Shift>r", |ui| {
                if let Some(terminal) = ui.selected() {
                    ui.rename(&terminal);
                }
            }),
            ("close", "<Control><Shift>w", |ui| {
                if let Some(terminal) = ui.selected() {
                    ui.request_close(&terminal);
                }
            }),
            ("next", "<Control>Tab", |ui| ui.step(1)),
            ("previous", "<Control><Shift>Tab", |ui| ui.step(-1)),
            ("skills", "<Control><Shift>k", |ui| ui.open_skills()),
        ];
        for (name, accel, run) in actions {
            let action = gio::SimpleAction::new(name, None);
            let ui = self.clone();
            action.connect_activate(move |_, _| run(&ui));
            self.window.add_action(&action);
            app.set_accels_for_action(&format!("win.{name}"), &[accel]);
        }
    }

    fn connect_list(self: &Rc<Self>) {
        let ui = self.clone();
        self.list.connect_row_selected(move |_, _| {
            let page = ui.selected().map(|terminal| terminal.id);
            ui.pages
                .set_visible_child_name(page.as_deref().unwrap_or(EMPTY_PAGE));
        });
        let ui = self.clone();
        self.list
            .connect_row_activated(move |_, row| ui.show(row.index() as usize));

        let click = gtk4::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        let ui = self.clone();
        click.connect_pressed(move |_, _, x, y| {
            let Some(row) = ui.list.row_at_y(y as i32) else {
                return;
            };
            ui.show(row.index() as usize);
            let origin = gtk4::graphene::Point::new(x as f32, y as f32);
            if let Some(point) = ui.list.compute_point(&ui.sidebar, &origin) {
                let area = gdk::Rectangle::new(point.x() as i32, point.y() as i32, 1, 1);
                ui.menu.set_pointing_to(Some(&area));
                ui.menu.popup();
            }
        });
        self.list.add_controller(click);
        for popover in [self.menu.upcast_ref(), &self.renaming] {
            let ui = self.clone();
            popover.connect_closed(move |_| ui.focus_selected());
        }
    }

    fn connect_status(self: &Rc<Self>) {
        let Some(monitor) = &self.monitor else {
            return;
        };
        let ui = Rc::downgrade(self);
        monitor.connect_changed(move |_, file, _, event| {
            // Antes do fim da gravação, o arquivo pode estar vazio.
            if event != gio::FileMonitorEvent::ChangesDoneHint {
                return;
            }
            if let (Some(ui), Some(name)) = (ui.upgrade(), file.basename()) {
                ui.update_status(&name.to_string_lossy());
            }
        });
    }

    fn update_status(self: &Rc<Self>, id: &str) {
        let next = self.refresh(id);
        if let Some(delay) = next.filter(|_| !self.ticking.replace(true)) {
            self.schedule_tick(delay);
        }
    }

    /// Relê o estado do disco e atualiza a linha do terminal. Devolve quanto falta
    /// para o cronômetro mudar, se houver um.
    fn refresh(&self, id: &str) -> Option<Duration> {
        let status = Status::read(&session::data_dir(), id);
        self.find(id)?.indicator.show(status.as_ref())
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

    fn add_new(self: &Rc<Self>) {
        let name = default_name(self.terminals.borrow().iter().map(|item| item.label.text()));
        self.add(&glib::uuid_string_random(), &name);
    }

    fn add(self: &Rc<Self>, id: &str, name: &str) {
        let label = gtk4::Label::builder()
            .label(name)
            .xalign(0.0)
            .hexpand(true)
            .single_line_mode(true)
            .ellipsize(pango::EllipsizeMode::End)
            .build();
        let close = icon_button("window-close-symbolic", "Fechar terminal");
        let content = gtk4::Box::builder().spacing(6).build();
        let row = gtk4::ListBoxRow::builder().child(&content).build();
        // Sem isto, o leitor de tela trocaria o nome pela dica, que mostra o estado.
        row.update_relation(&[accessible::Relation::LabelledBy(&[label.upcast_ref()])]);
        let indicator = Indicator::new(&row);
        content.append(&indicator.icon);
        content.append(&label);
        content.append(&indicator.time);
        content.append(&close);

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
        terminal.view.connect_child_exited(move |_, status| {
            // O cliente do tmux só termina com 0 quando a sessão acabou. Se o servidor
            // caiu, o histórico ainda serve para restaurar o terminal.
            if status == 0 {
                session::forget(&session::data_dir(), &id);
            } else if let Some(terminal) = ui.find(&id) {
                ui.lost.borrow_mut().push(terminal.saved());
            }
            ui.remove(&id);
        });

        self.pages.add_named(&terminal.view, Some(&terminal.id));
        self.terminals.borrow_mut().push(terminal.clone());
        self.list.append(&terminal.row);
        self.update_status(&terminal.id);
    }

    fn save(&self) {
        let state = State {
            terminals: self
                .terminals
                .borrow()
                .iter()
                .map(Terminal::saved)
                .collect(),
            lost: self.lost.borrow().clone(),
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
        let index = self.list.selected_row()?.index() as usize;
        self.terminals.borrow().get(index).cloned()
    }

    /// Seleciona o terminal e põe o foco nele.
    fn show(&self, index: usize) {
        let Some(terminal) = self.terminals.borrow().get(index).cloned() else {
            return;
        };
        self.list.select_row(Some(&terminal.row));
        terminal.view.grab_focus();
    }

    fn step(&self, offset: isize) {
        let Some(row) = self.list.selected_row() else {
            return;
        };
        let count = self.terminals.borrow().len() as isize;
        self.show((row.index() as isize + offset).rem_euclid(count) as usize);
    }

    fn rename(self: &Rc<Self>, terminal: &Terminal) {
        let entry = gtk4::Entry::builder()
            .text(terminal.label.text())
            .width_chars(25)
            .truncate_multiline(true)
            .build();
        entry.update_property(&[accessible::Property::Label("Nome do terminal")]);
        let (ui, label) = (Rc::downgrade(self), terminal.label.clone());
        entry.connect_activate(move |entry| {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            let name = entry.text();
            if !name.trim().is_empty() {
                label.set_text(name.trim());
                ui.save();
            }
            ui.renaming.popdown();
        });
        self.renaming.set_child(Some(&entry));
        if let Some(row) = terminal.row.compute_bounds(&self.sidebar) {
            let (x, y) = (row.x() as i32, row.y() as i32);
            let area = gdk::Rectangle::new(x, y, row.width() as i32, row.height() as i32);
            self.renaming.set_pointing_to(Some(&area));
        }
        self.renaming.popup();
        entry.grab_focus();
    }

    fn request_close(self: &Rc<Self>, terminal: &Terminal) {
        // Sem conseguir verificar, é mais seguro perguntar do que encerrar um comando.
        if !session::is_busy(session::SOCKET, &session::data_dir(), &terminal.id).unwrap_or(true) {
            self.close(terminal);
            return;
        }
        let dialog = gtk4::AlertDialog::builder()
            .modal(true)
            .message(format!("Fechar “{}”?", terminal.label.text()))
            .detail("Há um comando em execução neste terminal. Ele será encerrado.")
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

    /// A linha sai da lista quando a sessão termina, em `connect_child_exited`.
    fn close(&self, terminal: &Terminal) {
        // Um terminal que não chegou a abrir não tem processo para terminar.
        if terminal.view.pty().is_none() {
            session::forget(&session::data_dir(), &terminal.id);
            self.remove(&terminal.id);
            return;
        }
        if let Err(error) = session::close(session::SOCKET, &terminal.id) {
            crate::show_error(&terminal.view, &error.to_string());
        }
    }

    fn remove(&self, id: &str) {
        let Some(index) = self
            .terminals
            .borrow()
            .iter()
            .position(|item| item.id == id)
        else {
            return;
        };
        let was_selected = self.selected().is_some_and(|item| item.id == id);
        let terminal = self.terminals.borrow_mut().remove(index);
        self.list.remove(&terminal.row);
        self.pages.remove(&terminal.view);
        self.save();
        if was_selected {
            self.renaming.popdown();
            let last = self.terminals.borrow().len().saturating_sub(1);
            self.show(index.min(last));
        }
    }
}

fn monitor_status() -> Option<gio::FileMonitor> {
    let dir = gio::File::for_path(session::data_dir().join(status::DIR));
    dir.monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        .inspect_err(|error| eprintln!("Não foi possível acompanhar os terminais: {error}"))
        .ok()
}

/// O tema padrão do GTK pinta de branco o botão da linha selecionada, que tem
/// fundo claro.
fn load_css(window: &gtk4::ApplicationWindow) {
    let css = gtk4::CssProvider::new();
    css.load_from_data(".navigation-sidebar row:selected button { color: inherit; }");
    gtk4::style_context_add_provider_for_display(
        &WidgetExt::display(window),
        &css,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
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
    let page = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Center)
        .build();
    page.append(&gtk4::Label::new(Some("Nenhum terminal aberto")));
    let new = gtk4::Button::with_label("Novo terminal");
    new.set_action_name(Some("win.new"));
    page.append(&new);
    page
}
