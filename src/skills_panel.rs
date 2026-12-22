//! Painel de consulta das skills e dos plugins do Claude.

use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{accessible, gdk, gio, glib, pango};

use crate::session;
use crate::skills::{self, Plugin, Skill};
use crate::window::icon_button;

const CLAUDE_TIMEOUT: Duration = Duration::from_secs(15);
const ALL_SCOPES: &str = "todos";
const SCOPES: [&str; 7] = [
    ALL_SCOPES,
    "pessoal",
    "projeto",
    "plugin",
    "conta",
    "local",
    "gerenciado",
];
const DESCRIPTION_LINES: i32 = 2;

/// Texto já pronto de uma linha das listas.
struct Item {
    name: String,
    scope: String,
    details: String,
    description: String,
    state: ItemState,
}

#[derive(Clone, Copy, PartialEq)]
enum ItemState {
    Active,
    Inactive,
    Failed,
}

enum Notice<'a> {
    None,
    Loading,
    /// Parte da lista não pôde ser lida.
    Failed(&'a str),
}

struct Column {
    root: gtk4::Box,
    title: gtk4::Label,
    /// Ladrilho e texto do aviso, visíveis só enquanto há um.
    notice: gtk4::Box,
    tile: gtk4::Label,
    status: gtk4::Label,
    placeholder: gtk4::Label,
    list: gtk4::ListBox,
    /// Na ordem das linhas da lista.
    items: Rc<RefCell<Vec<Item>>>,
}

struct Panel {
    window: gtk4::Window,
    terminal: Option<String>,
    search: gtk4::SearchEntry,
    scope: gtk4::DropDown,
    folder: gtk4::Label,
    skills: Column,
    plugins: Column,
    /// Identifica a leitura mais recente, para descartar a resposta das anteriores.
    reading: Cell<u32>,
}

/// `terminal` é o identificador do terminal que define a pasta do projeto.
pub fn open(parent: &gtk4::ApplicationWindow, terminal: Option<String>) -> gtk4::Window {
    let panel = Rc::new(Panel::build(parent, terminal));
    panel.connect();
    panel.refresh();
    panel.window.present();
    panel.search.grab_focus();

    let window = panel.window.clone();
    // Só a janela mantém o painel vivo; os demais sinais usam referências fracas.
    window.connect_destroy(move |_| panel.reading.set(0));
    window
}

impl Panel {
    fn build(parent: &gtk4::ApplicationWindow, terminal: Option<String>) -> Self {
        let search = gtk4::SearchEntry::builder()
            .placeholder_text("Filtrar por nome")
            .hexpand(true)
            .build();
        search.update_property(&[accessible::Property::Label("Filtrar por nome")]);
        let scope = gtk4::DropDown::from_strings(&SCOPES);
        scope.update_property(&[accessible::Property::Label("Filtrar por escopo")]);
        let filters = gtk4::Box::builder().spacing(6).build();
        filters.append(&search);
        filters.append(&gtk4::Label::new(Some("Escopo:")));
        filters.append(&scope);
        let refresh = icon_button("view-refresh-symbolic", "Atualizar (F5)");
        refresh.set_action_name(Some("panel.refresh"));
        filters.append(&refresh);

        let folder = text("", &["dim-label"]);
        folder.set_ellipsize(pango::EllipsizeMode::Middle);
        let note = text(
            "As skills embutidas no Claude não têm arquivo e não são listadas.",
            &["dim-label"],
        );
        note.set_wrap(true);

        let skills = Column::new();
        let plugins = Column::new();
        let columns = gtk4::Box::builder()
            .spacing(12)
            .homogeneous(true)
            .margin_top(8)
            .vexpand(true)
            .build();
        columns.append(&skills.root);
        columns.append(&plugins.root);

        let content = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(8)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        content.append(&filters);
        content.append(&folder);
        content.append(&columns);
        content.append(&note);

        let window = gtk4::Window::builder()
            .title("Skills e plugins do Claude")
            .css_classes(["panel"])
            .transient_for(parent)
            .modal(true)
            .destroy_with_parent(true)
            .default_width(900)
            .default_height(560)
            .child(&content)
            .build();
        Self {
            window,
            terminal,
            search,
            scope,
            folder,
            skills,
            plugins,
            reading: Cell::new(0),
        }
    }

    fn connect(self: &Rc<Self>) {
        let refresh = gio::SimpleAction::new("refresh", None);
        let panel = Rc::downgrade(self);
        refresh.connect_activate(move |_, _| {
            if let Some(panel) = panel.upgrade() {
                panel.refresh();
            }
        });
        let actions = gio::SimpleActionGroup::new();
        actions.add_action(&refresh);
        self.window.insert_action_group("panel", Some(&actions));

        let shortcuts = gtk4::ShortcutController::new();
        shortcuts.add_shortcut(gtk4::Shortcut::new(
            Some(gtk4::KeyvalTrigger::new(
                gdk::Key::F5,
                gdk::ModifierType::empty(),
            )),
            Some(gtk4::NamedAction::new("panel.refresh")),
        ));
        shortcuts.add_shortcut(gtk4::Shortcut::new(
            Some(gtk4::KeyvalTrigger::new(
                gdk::Key::Escape,
                gdk::ModifierType::empty(),
            )),
            Some(gtk4::NamedAction::new("window.close")),
        ));
        self.window.add_controller(shortcuts);
        // O campo de busca consome o Esc antes do atalho da janela.
        let window = self.window.downgrade();
        self.search.connect_stop_search(move |_| {
            if let Some(window) = window.upgrade() {
                window.close();
            }
        });

        for column in [&self.skills, &self.plugins] {
            let (panel, items) = (Rc::downgrade(self), column.items.clone());
            column.list.set_filter_func(move |row| {
                let items = items.borrow();
                let (Some(panel), Some(item)) = (panel.upgrade(), items.get(row.index() as usize))
                else {
                    return true;
                };
                panel.accepts(item)
            });
        }
        let panel = Rc::downgrade(self);
        self.search
            .connect_search_changed(move |_| Self::filter(&panel));
        let panel = Rc::downgrade(self);
        self.scope
            .connect_selected_notify(move |_| Self::filter(&panel));
    }

    fn accepts(&self, item: &Item) -> bool {
        let scope = SCOPES[self.scope.selected() as usize];
        let name = self.search.text().trim().to_lowercase();
        (scope == ALL_SCOPES || scope == item.scope) && item.name.to_lowercase().contains(&name)
    }

    fn filter(panel: &Weak<Self>) {
        if let Some(panel) = panel.upgrade() {
            panel.skills.list.invalidate_filter();
            panel.plugins.list.invalidate_filter();
        }
    }

    fn refresh(self: &Rc<Self>) {
        let reading = self.reading.get() + 1;
        self.reading.set(reading);
        self.skills.set_loading();
        self.plugins.set_loading();

        let terminal = self.terminal.clone();
        let panel = Rc::downgrade(self);
        let current = move || {
            let panel = panel.upgrade()?;
            (panel.reading.get() == reading).then_some(panel)
        };
        glib::spawn_future_local(async move {
            let read = gio::spawn_blocking(move || {
                let folder = terminal.and_then(|id| session::current_dir(session::SOCKET, &id));
                let config = skills::config_dir();
                let local = skills::local(&config, &session::home(), folder.as_deref());
                (skills::merge([local]), folder)
            });
            let Ok((local, folder)) = read.await else {
                return;
            };
            let Some(panel) = current() else {
                return;
            };
            panel.folder.set_text(&match &folder {
                Some(folder) => format!("Pasta do terminal: {}", folder.display()),
                None => "Sem a pasta do terminal, as skills de projeto não são listadas.".into(),
            });
            panel.show_skills(&local);
            drop(panel);

            // Os plugins vêm depois, para uma demora ou falha do Claude não esconder o resto.
            let plugins = list_plugins(folder).await;
            let read = gio::spawn_blocking(move || {
                let from_plugins = skills::from_plugins(plugins.as_deref().unwrap_or_default());
                (skills::merge([local, from_plugins]), plugins)
            });
            let Ok((all, plugins)) = read.await else {
                return;
            };
            let Some(panel) = current() else {
                return;
            };
            panel.show_skills(&all);
            panel.show_plugins(plugins);
        });
    }

    fn show_skills(&self, skills: &[Skill]) {
        let invalid = skills.iter().filter(|skill| skill.content.is_err()).count();
        let warning = match invalid {
            1 => "1 arquivo inválido foi ignorado. Ele está no fim da lista.".into(),
            count => format!("{count} arquivos inválidos foram ignorados. Estão no fim da lista."),
        };
        let notice = match invalid {
            0 => Notice::None,
            _ => Notice::Failed(&warning),
        };
        let title = format!("Skills ({})", skills.len() - invalid);
        self.skills
            .show(&title, notice, skills.iter().map(skill_item).collect());
    }

    fn show_plugins(&self, plugins: Result<Vec<Plugin>, String>) {
        match plugins {
            Ok(plugins) => {
                let title = format!("Plugins ({})", plugins.len());
                let items = plugins.iter().map(plugin_item).collect();
                self.plugins.show(&title, Notice::None, items);
            }
            Err(reason) => {
                let status = format!("{reason} As skills de plugins também não são listadas.");
                self.plugins
                    .show("Plugins", Notice::Failed(&status), Vec::new());
            }
        }
    }
}

impl Column {
    fn new() -> Self {
        let title = text("", &["heading"]);
        let tile = text("", &["tile"]);
        tile.set_xalign(0.5);
        tile.set_valign(gtk4::Align::Center);
        let status = text("", &[]);
        status.set_wrap(true);
        status.set_wrap_mode(pango::WrapMode::WordChar);
        let notice = gtk4::Box::builder().spacing(8).build();
        notice.append(&tile);
        notice.append(&status);
        let placeholder = gtk4::Label::builder()
            .margin_top(24)
            .wrap(true)
            .css_classes(["dim-label"])
            .build();
        let list = gtk4::ListBox::builder().build();
        list.set_placeholder(Some(&placeholder));
        list.connect_row_activated(|_, row| toggle_description(row));
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&list)
            .build();
        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .build();
        root.append(&title);
        root.append(&notice);
        root.append(&scroll);
        Self {
            root,
            title,
            notice,
            tile,
            status,
            placeholder,
            list,
            items: Rc::default(),
        }
    }

    fn set_loading(&self) {
        self.placeholder.set_text("");
        self.set_notice(Notice::Loading);
    }

    fn set_notice(&self, notice: Notice) {
        let (class, symbol, message) = match notice {
            Notice::None => ("", "", ""),
            Notice::Loading => ("running", "", "Carregando…"),
            Notice::Failed(message) => ("failed", "!", message),
        };
        self.notice.set_css_classes(&["status", class]);
        self.tile.set_text(symbol);
        self.status.set_text(message);
        self.notice.set_visible(!message.is_empty());
    }

    fn show(&self, title: &str, notice: Notice, items: Vec<Item>) {
        self.title.set_text(title);
        self.list
            .update_property(&[accessible::Property::Label(title)]);
        // Uma falha já explica por que a lista está vazia.
        let failed = items.is_empty() && matches!(notice, Notice::Failed(_));
        let placeholder = match failed {
            true => "",
            false => "Nenhum item para mostrar",
        };
        self.placeholder.set_text(placeholder);
        self.set_notice(notice);
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        self.items.replace(items);
        for item in self.items.borrow().iter() {
            self.list.append(&item_row(item));
        }
        self.list.invalidate_filter();
    }
}

fn skill_item(skill: &Skill) -> Item {
    let plugin = skill.plugin.as_ref();
    let (details, description) = match &skill.content {
        Ok(description) => (String::new(), description.clone()),
        Err(reason) => (
            format!("Ignorada, arquivo inválido: {reason}"),
            skill.path.display().to_string(),
        ),
    };
    let plugin = plugin.map(|name| format!("Plugin: {name}"));
    let details = [plugin.unwrap_or_default(), details];
    Item {
        name: skill.name.clone(),
        scope: skill.scope.into(),
        details: joined(&details),
        description,
        state: match skill.content {
            Ok(_) => ItemState::Active,
            Err(_) => ItemState::Failed,
        },
    }
}

fn plugin_item(plugin: &Plugin) -> Item {
    let version = match plugin.version() {
        Some(version) => format!("versão {}", skills::clean(version)),
        None => "versão não informada".into(),
    };
    let source = plugin.source().map(|source| format!("origem: {source}"));
    let project = plugin.project_path.as_ref();
    let project = project.map(|path| format!("projeto: {}", path.display()));
    let details = [
        plugin.status().into(),
        version,
        source.unwrap_or_default(),
        project.unwrap_or_default(),
    ];
    Item {
        name: skills::clean(plugin.name()),
        scope: plugin.scope().into(),
        details: joined(&details),
        description: plugin.details(),
        state: match plugin.enabled {
            true => ItemState::Active,
            false => ItemState::Inactive,
        },
    }
}

fn joined(parts: &[String]) -> String {
    let parts: Vec<&str> = parts
        .iter()
        .map(String::as_str)
        .filter(|part| !part.is_empty())
        .collect();
    parts.join(" · ")
}

fn item_row(item: &Item) -> gtk4::ListBoxRow {
    let name = text(&item.name, &["name"]);
    name.set_hexpand(true);
    name.set_ellipsize(pango::EllipsizeMode::End);
    let header = gtk4::Box::builder().spacing(8).build();
    if item.state == ItemState::Failed {
        let tile = text("!", &["tile"]);
        tile.set_xalign(0.5);
        tile.set_valign(gtk4::Align::Center);
        header.append(&tile);
    }
    header.append(&name);
    header.append(&text(&item.scope, &["scope"]));

    let content = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .build();
    content.append(&header);
    if !item.details.is_empty() {
        let details = text(&item.details, &["details"]);
        details.set_wrap(true);
        details.set_wrap_mode(pango::WrapMode::WordChar);
        content.append(&details);
    }
    if !item.description.is_empty() {
        let description = text(&item.description, &[]);
        description.set_wrap(true);
        description.set_wrap_mode(pango::WrapMode::WordChar);
        description.set_ellipsize(pango::EllipsizeMode::End);
        description.set_lines(DESCRIPTION_LINES);
        content.append(&description);
    }
    let state = match item.state {
        ItemState::Active => "active",
        ItemState::Inactive => "inactive",
        ItemState::Failed => "failed",
    };
    gtk4::ListBoxRow::builder()
        .child(&content)
        .css_classes(["item", state])
        .build()
}

/// Mostra a descrição inteira ou volta ao resumo.
fn toggle_description(row: &gtk4::ListBoxRow) {
    let description = row
        .child()
        .and_then(|content| content.last_child())
        .and_downcast::<gtk4::Label>();
    let Some(description) = description else {
        return;
    };
    let is_short = description.ellipsize() == pango::EllipsizeMode::End;
    let (ellipsize, lines) = match is_short {
        true => (pango::EllipsizeMode::None, -1),
        false => (pango::EllipsizeMode::End, DESCRIPTION_LINES),
    };
    description.set_ellipsize(ellipsize);
    description.set_lines(lines);
}

/// Sempre texto puro: o conteúdo vem de arquivos de terceiros.
fn text(content: &str, classes: &[&str]) -> gtk4::Label {
    gtk4::Label::builder()
        .label(content)
        .use_markup(false)
        .xalign(0.0)
        .css_classes(classes)
        .build()
}

/// Roda na pasta do terminal, porque os plugins ativos dependem do projeto.
async fn list_plugins(folder: Option<PathBuf>) -> Result<Vec<Plugin>, String> {
    let claude = skills::find_claude()
        .ok_or("O Claude não está instalado ou não foi encontrado no PATH nem em ~/.local/bin.")?;
    let launcher = gio::SubprocessLauncher::new(
        gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE,
    );
    launcher.set_cwd(folder.unwrap_or_else(session::home));
    let argv = [
        claude.as_os_str(),
        "plugin".as_ref(),
        "list".as_ref(),
        OsStr::new("--json"),
    ];
    let process = launcher
        .spawn(&argv)
        .map_err(|error| format!("Não foi possível executar o Claude: {error}."))?;

    let output = glib::future_with_timeout(CLAUDE_TIMEOUT, process.communicate_future(None)).await;
    let Ok(output) = output else {
        process.force_exit();
        return Err("O Claude demorou demais para listar os plugins.".into());
    };
    let (stdout, stderr) =
        output.map_err(|error| format!("Não foi possível ler a resposta do Claude: {error}."))?;
    if !process.is_successful() {
        let stderr = stderr.unwrap_or_else(|| glib::Bytes::from_static(b""));
        let message = skills::clean(&String::from_utf8_lossy(&stderr));
        let message: String = message.chars().take(300).collect();
        return Err(format!("O Claude falhou ao listar os plugins: {message}."));
    }
    skills::parse_plugins(&stdout.unwrap_or_else(|| glib::Bytes::from_static(b"")))
}
