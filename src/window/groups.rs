//! Grupos na barra lateral: cabeçalhos, menus, teclado, arrastar e apagar.

use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{accessible, gdk, gio, glib, pango};

use super::{Terminal, Window};
use crate::alert::{self, Outcome};
use crate::indicator::set_state;
use crate::layout::{Group, Item, Place};
use crate::session;

const DROP_CLASSES: [&str; 3] = ["drop-before", "drop-after", "drop-into"];
const INDENT: i32 = 18;

/// Cabeçalho de um grupo. Só usa texto, pelo mesmo motivo de `Indicator::icon`.
#[derive(Clone)]
pub struct Header {
    id: String,
    row: gtk4::ListBoxRow,
    arrow: gtk4::Label,
    name: gtk4::Label,
    /// Estado que mais importa entre os terminais escondidos, e quantos o têm.
    tile: gtk4::Label,
    alert: gtk4::Label,
    /// Avisa, com o grupo recolhido, algo sobre os terminais que ele esconde.
    mark: gtk4::Label,
    count: gtk4::Label,
}

/// Identificador do terminal ou grupo arrastado. É um tipo próprio para que outros
/// programas não o recebam como texto.
#[derive(Clone, glib::Boxed)]
#[boxed_type(name = "SurubashDraggedRow")]
struct DraggedRow(String);

/// Terminal que será encerrado, e se está processando.
type Doomed = (String, bool);

impl Header {
    fn new(group: &Group) -> Self {
        let name = gtk4::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .single_line_mode(true)
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes(["name"])
            .build();
        let arrow = gtk4::Label::builder().css_classes(["arrow"]).build();
        let tile = gtk4::Label::builder()
            .valign(gtk4::Align::Center)
            .css_classes(["tile"])
            .build();
        let alert = gtk4::Label::builder()
            .css_classes(["alert", "numeric"])
            .build();
        let mark = gtk4::Label::builder().css_classes(["mark"]).build();
        let count = gtk4::Label::builder()
            .css_classes(["count", "numeric"])
            .build();
        let content = gtk4::Box::builder().spacing(8).build();
        content.append(&arrow);
        content.append(&name);
        content.append(&tile);
        content.append(&alert);
        content.append(&mark);
        content.append(&count);
        let row = gtk4::ListBoxRow::builder()
            .name(&group.id)
            .selectable(false)
            .css_classes(["group"])
            .child(&content)
            .build();
        row.update_relation(&[accessible::Relation::LabelledBy(&[name.upcast_ref()])]);
        Self {
            id: group.id.clone(),
            row,
            arrow,
            name,
            tile,
            alert,
            mark,
            count,
        }
    }

    fn show(
        &self,
        group: &Group,
        count: usize,
        hides_selected: bool,
        alert: Option<(Outcome, usize)>,
    ) {
        self.arrow.set_text(if group.collapsed { "▸" } else { "▾" });
        self.name.set_text(&group.name);
        self.count.set_text(&count.to_string());
        self.mark.set_text(if hides_selected { "◂" } else { "" });
        self.tile.set_visible(alert.is_some());
        self.alert.set_visible(alert.is_some());
        set_state(&self.row, alert.map_or("", |(outcome, _)| outcome.class()));
        if let Some((outcome, total)) = alert {
            self.tile.set_text(outcome.symbol());
            self.alert.set_text(&total.to_string());
        }
        let selected = hides_selected.then(|| "O terminal aberto está neste grupo".to_owned());
        let alert = alert.map(|(outcome, total)| describe_alert(outcome, total));
        let notes: Vec<String> = alert.into_iter().chain(selected).collect();
        let tooltip = (!notes.is_empty()).then(|| notes.join(". "));
        self.row.set_tooltip_text(tooltip.as_deref());
        let terminals = match count {
            1 => "Grupo com 1 terminal".into(),
            count => format!("Grupo com {count} terminais"),
        };
        let description = tooltip.map_or(terminals.clone(), |text| format!("{terminals}. {text}"));
        self.row
            .update_property(&[accessible::Property::Description(&description)]);
        self.row
            .update_state(&[accessible::State::Expanded(Some(!group.collapsed))]);
    }
}

impl Window {
    pub(super) fn connect_groups(self: &Rc<Self>) {
        let ui = self.clone();
        self.list.set_sort_func(move |first, second| {
            let layout = ui.layout.borrow();
            let position = |row: &gtk4::ListBoxRow| {
                let name = row.widget_name();
                layout.ids().position(|id| id == name)
            };
            position(first).cmp(&position(second)).into()
        });
        self.connect_group_actions();
        self.connect_keys();
        self.connect_drop();
    }

    /// Ações dos menus, que recebem o identificador do grupo.
    fn connect_group_actions(self: &Rc<Self>) {
        type Action = fn(&Rc<Window>, &str);
        let actions: [(&str, Action); 5] = [
            ("new-in-group", |ui, id| ui.add_new(Some(id))),
            ("rename-group", |ui, id| ui.rename_group(id)),
            ("toggle-group", |ui, id| ui.toggle(id)),
            ("delete-group", |ui, id| ui.request_delete(id, &[])),
            ("move-to-group", |ui, id| {
                if let Some(terminal) = ui.selected() {
                    ui.relocate(&terminal.id, &Place::Into(id.to_owned()));
                }
            }),
        ];
        for (name, run) in actions {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
            let ui = self.clone();
            action.connect_activate(move |_, id| {
                if let Some(id) = id.and_then(glib::Variant::str) {
                    run(&ui, id);
                }
            });
            self.window.add_action(&action);
        }
        let action = gio::SimpleAction::new("leave-group", None);
        let ui = self.clone();
        action.connect_activate(move |_, _| ui.leave_group());
        self.window.add_action(&action);
    }

    /// Teclas que só valem com o foco na barra lateral.
    fn connect_keys(self: &Rc<Self>) {
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let ui = self.clone();
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let Some(row) = ui.list.focus_child().and_downcast::<gtk4::ListBoxRow>() else {
                return glib::Propagation::Proceed;
            };
            let header = ui.focused_group();
            let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
            match (key, header) {
                (gdk::Key::Escape, _) => ui.focus_selected(),
                (gdk::Key::Menu, _) => ui.open_menu(&row, None),
                (gdk::Key::F10, _) if shift => ui.open_menu(&row, None),
                (gdk::Key::Left, Some(group)) => ui.set_collapsed(&group, true),
                (gdk::Key::Right, Some(group)) => ui.set_collapsed(&group, false),
                (gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::space, Some(group)) => {
                    ui.toggle(&group);
                }
                (gdk::Key::Left, None) => ui.focus_header_of(&row.widget_name()),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.list.add_controller(keys);
    }

    fn connect_drop(self: &Rc<Self>) {
        let target = gtk4::DropTarget::new(DraggedRow::static_type(), gdk::DragAction::MOVE);
        // Sem isto, o que está sendo arrastado só seria conhecido ao soltar.
        target.set_preload(true);
        let ui = self.clone();
        target.connect_motion(move |target, _, y| {
            let dragged = target.value_as::<DraggedRow>();
            let (row, class, _) = ui.drop_place(dragged.as_ref(), y);
            ui.clear_drop_mark();
            if let Some(row) = row {
                row.add_css_class(class);
            }
            gdk::DragAction::MOVE
        });
        let ui = self.clone();
        target.connect_leave(move |_| ui.clear_drop_mark());
        let ui = self.clone();
        target.connect_drop(move |_, value, _, y| {
            ui.clear_drop_mark();
            let Ok(dragged) = value.get::<DraggedRow>() else {
                return false;
            };
            let (_, _, place) = ui.drop_place(Some(&dragged), y);
            ui.relocate(&dragged.0, &place);
            ui.focus_selected();
            true
        });
        self.list.add_controller(target);
    }

    /// Linha a marcar, com a classe, e destino do que for solto na altura `y`. O terço
    /// de cima do cabeçalho serve para pôr um terminal antes do grupo.
    fn drop_place(
        &self,
        dragged: Option<&DraggedRow>,
        y: f64,
    ) -> (Option<gtk4::ListBoxRow>, &'static str, Place) {
        let [before, after, into] = DROP_CLASSES;
        let Some(row) = self.list.row_at_y(y as i32) else {
            return (None, into, Place::End);
        };
        let bounds = row.compute_bounds(&self.list);
        let fraction = bounds.map_or(0.0, |area| (y as f32 - area.y()) / area.height());
        let anchor = row.widget_name().to_string();
        let layout = self.layout.borrow();
        let is_terminal = dragged.is_none_or(|dragged| layout.group(&dragged.0).is_none());
        if is_terminal && layout.group(&anchor).is_some() && fraction >= 1.0 / 3.0 {
            return (Some(row), into, Place::Into(anchor));
        }
        if fraction < 0.5 {
            return (Some(row), before, Place::Before(anchor));
        }
        (Some(row), after, Place::After(anchor))
    }

    fn clear_drop_mark(&self) {
        let mut child = self.list.first_child();
        while let Some(row) = child {
            for class in DROP_CLASSES {
                row.remove_css_class(class);
            }
            child = row.next_sibling();
        }
    }

    pub(super) fn add_header(self: &Rc<Self>, group: &Group) {
        let header = Header::new(group);
        make_draggable(&header.row, &header.name);
        self.headers.borrow_mut().push(header.clone());
        self.list.append(&header.row);
    }

    /// Leva a ordem e os grupos de `layout` para a lista. Só as linhas mudam: os
    /// terminais ficam na pilha de páginas, sem perceber.
    pub(super) fn arrange(&self) {
        for terminal in self.terminals.borrow().iter() {
            let layout = self.layout.borrow();
            let group = layout.group_of(&terminal.id);
            let indent = group.map_or(0, |_| INDENT);
            if let Some(content) = terminal.row.child() {
                content.set_margin_start(indent);
            }
            terminal
                .row
                .set_visible(group.is_none_or(|group| !group.collapsed));
        }
        self.list.invalidate_sort();
        self.update_headers();
    }

    pub(super) fn update_headers(&self) {
        let selected = self.selected().map(|terminal| terminal.id);
        let layout = self.layout.borrow();
        for header in self.headers.borrow().iter() {
            let Some(group) = layout.group(&header.id) else {
                continue;
            };
            let count = self.members(group).len();
            let holds_selected = selected
                .as_ref()
                .is_some_and(|id| group.terminals.contains(id));
            // Em um grupo aberto, as próprias linhas mostram o destaque.
            let hidden = group.terminals.iter().filter(|_| group.collapsed);
            let outcomes: Vec<_> = hidden.filter_map(|id| self.highlight(id)).collect();
            let alert = alert::summary(&outcomes);
            header.show(group, count, group.collapsed && holds_selected, alert);
        }
    }

    /// Terminais do grupo que estão na barra lateral.
    fn members(&self, group: &Group) -> Vec<Terminal> {
        group
            .terminals
            .iter()
            .filter_map(|id| self.find(id))
            .collect()
    }

    /// Terminais na ordem da barra lateral, e se cada um está visível nela.
    pub(super) fn order(&self) -> Vec<(Terminal, bool)> {
        let layout = self.layout.borrow();
        let terminals = layout.ids().filter_map(|id| self.find(id));
        terminals
            .map(|terminal| {
                let group = layout.group_of(&terminal.id);
                let visible = group.is_none_or(|group| !group.collapsed);
                (terminal, visible)
            })
            .collect()
    }

    pub(super) fn relocate(&self, id: &str, place: &Place) {
        if !self.layout.borrow_mut().relocate(id, place) {
            return;
        }
        self.arrange();
        self.save();
    }

    /// Move o grupo em foco ou o terminal selecionado uma posição.
    pub(super) fn move_by(&self, down: bool) {
        let selected = || self.selected().map(|terminal| terminal.id);
        let Some(id) = self.focused_group().or_else(selected) else {
            return;
        };
        let is_shown = |id: &str| self.find(id).is_some();
        let place = self.layout.borrow().step(&id, down, is_shown);
        if let Some(place) = place {
            self.relocate(&id, &place);
        }
    }

    fn leave_group(&self) {
        let Some(terminal) = self.selected() else {
            return;
        };
        let group = self
            .layout
            .borrow()
            .group_of(&terminal.id)
            .map(|group| group.id.clone());
        if let Some(group) = group {
            self.relocate(&terminal.id, &Place::After(group));
        }
    }

    /// Grupo cujo cabeçalho está com o foco do teclado.
    pub(super) fn focused_group(&self) -> Option<String> {
        let row = gtk4::prelude::GtkWindowExt::focus(&self.window)?;
        let layout = self.layout.borrow();
        Some(layout.group(&row.widget_name())?.id.clone())
    }

    fn header_row(&self, group: &str) -> Option<gtk4::ListBoxRow> {
        let headers = self.headers.borrow();
        let header = headers.iter().find(|header| header.id == group)?;
        Some(header.row.clone())
    }

    fn focus_header_of(&self, terminal: &str) {
        let group = self
            .layout
            .borrow()
            .group_of(terminal)
            .map(|group| group.id.clone());
        if let Some(row) = group.and_then(|group| self.header_row(&group)) {
            row.grab_focus();
        }
    }

    pub(super) fn focus_sidebar(&self) {
        let Some(row) = self.list.selected_row() else {
            self.list.child_focus(gtk4::DirectionType::TabForward);
            return;
        };
        if row.get_visible() {
            row.grab_focus();
            return;
        }
        self.focus_header_of(&row.widget_name());
    }

    pub(super) fn toggle(&self, group: &str) {
        let collapsed = self
            .layout
            .borrow()
            .group(group)
            .is_some_and(|group| group.collapsed);
        self.set_collapsed(group, !collapsed);
    }

    pub(super) fn set_collapsed(&self, group: &str, collapsed: bool) {
        if let Some(group) = self.layout.borrow_mut().group_mut(group) {
            group.collapsed = collapsed;
        }
        self.arrange();
        self.save();
    }

    pub(super) fn new_group(self: &Rc<Self>) {
        self.ask_name(&self.new_group, "", "Nome do novo grupo", |ui, name| {
            let group = Group {
                id: glib::uuid_string_random().into(),
                name: name.to_owned(),
                collapsed: false,
                terminals: Vec::new(),
            };
            let item = Item::Group(group.clone());
            ui.layout.borrow_mut().insert(item, &Place::End);
            ui.add_header(&group);
            ui.arrange();
        });
    }

    pub(super) fn rename_group(self: &Rc<Self>, id: &str) {
        let Some(row) = self.header_row(id) else {
            return;
        };
        let group = self.layout.borrow().group(id).cloned();
        let name = group.map(|group| group.name).unwrap_or_default();
        let id = id.to_owned();
        self.ask_name(&row, &name, "Nome do grupo", move |ui, name| {
            if let Some(group) = ui.layout.borrow_mut().group_mut(&id) {
                group.name = name.to_owned();
            }
            ui.update_headers();
        });
    }

    /// Abre o menu da linha. Sem `point`, aponta para a linha inteira.
    pub(super) fn open_menu(&self, row: &gtk4::ListBoxRow, point: Option<(f64, f64)>) {
        let id = row.widget_name();
        let group = self.layout.borrow().group(&id).cloned();
        let model = match (group, self.find(&id)) {
            (Some(group), _) => group_menu(&group),
            (None, Some(terminal)) => {
                self.show(&terminal);
                self.terminal_menu(&terminal.id)
            }
            _ => return,
        };
        let area = match point {
            Some((x, y)) => gdk::Rectangle::new(x as i32, y as i32, 1, 1),
            None => self.area_of(row),
        };
        self.menu.set_menu_model(Some(&model));
        self.menu.set_pointing_to(Some(&area));
        self.menu.popup();
    }

    fn terminal_menu(&self, id: &str) -> gio::Menu {
        let menu = gio::Menu::new();
        menu.append(Some("Renomear"), Some("win.rename"));
        let layout = self.layout.borrow();
        let current = layout.group_of(id).map(|group| &group.id);
        let places = gio::Menu::new();
        for group in layout.groups().filter(|group| Some(&group.id) != current) {
            // No menu, um sublinhado marcaria a tecla de atalho do item.
            let label = group.name.replace('_', "__");
            places.append_item(&item_for(&label, "win.move-to-group", &group.id));
        }
        if current.is_some() {
            let outside = gio::Menu::new();
            outside.append(Some("Fora dos grupos"), Some("win.leave-group"));
            places.append_section(None, &outside);
        }
        if places.n_items() > 0 {
            menu.append_submenu(Some("Mover para"), &places);
        }
        menu.append(Some("Fechar"), Some("win.close"));
        menu
    }

    /// Pede confirmação se algum terminal do grupo ainda não estiver em `confirmed` ou
    /// tiver começado a processar desde então. Assim, um grupo vazio é apagado sem
    /// pergunta, e o que muda com o diálogo aberto é perguntado de novo.
    pub(super) fn request_delete(self: &Rc<Self>, id: &str, confirmed: &[Doomed]) {
        let Some(group) = self.layout.borrow().group(id).cloned() else {
            return;
        };
        let members = self.members(&group).into_iter();
        let doomed: Vec<Doomed> = members
            .map(|terminal| {
                let busy = Self::is_busy(&terminal);
                (terminal.id, busy)
            })
            .collect();
        if is_covered(&doomed, confirmed) {
            self.delete_group(id, &doomed);
            return;
        }
        let changed = if confirmed.is_empty() {
            ""
        } else {
            "A situação dos terminais mudou. "
        };
        let detail = format!("{changed}{}", describe(&doomed));
        let dialog = gtk4::AlertDialog::builder()
            .modal(true)
            .message(format!("Apagar o grupo “{}”?", group.name))
            .detail(detail)
            .buttons(["Cancelar", "Apagar grupo"])
            .cancel_button(0)
            .default_button(0)
            .build();
        let ui = self.clone();
        dialog.choose(Some(&self.window), gio::Cancellable::NONE, move |answer| {
            if answer == Ok(1) {
                ui.request_delete(&group.id, &doomed);
            }
        });
    }

    /// O grupo só some se todos os terminais puderem ser encerrados.
    fn delete_group(&self, id: &str, doomed: &[Doomed]) {
        for (terminal, _) in doomed {
            if let Some(terminal) = self.find(terminal) {
                self.close(&terminal);
            }
        }
        let group = self.layout.borrow().group(id).cloned();
        if group.is_some_and(|group| !self.members(&group).is_empty()) {
            return;
        }
        self.layout.borrow_mut().remove_group(id);
        if let Some(row) = self.header_row(id) {
            self.list.remove(&row);
        }
        self.headers.borrow_mut().retain(|header| header.id != id);
        self.arrange();
        self.save();
        self.focus_selected();
    }

    pub(super) fn is_busy(terminal: &Terminal) -> bool {
        if let Some(agent) = Self::agent(terminal) {
            return agent.is_busy();
        }
        // Sem conseguir verificar, é mais seguro perguntar do que encerrar um comando.
        session::is_busy(session::SOCKET, &session::data_dir(), &terminal.id).unwrap_or(true)
    }
}

/// Permite arrastar a linha, identificada pelo nome do widget.
pub(super) fn make_draggable(row: &gtk4::ListBoxRow, label: &gtk4::Label) {
    let source = gtk4::DragSource::builder()
        .actions(gdk::DragAction::MOVE)
        .build();
    let id = row.widget_name().to_string();
    source.connect_prepare(move |_, _, _| {
        let dragged = DraggedRow(id.clone()).to_value();
        Some(gdk::ContentProvider::for_value(&dragged))
    });
    let label = label.downgrade();
    source.connect_drag_begin(move |_, drag| {
        let name = label.upgrade().map(|label| label.text());
        let icon = gtk4::Label::new(name.as_deref());
        gtk4::DragIcon::for_drag(drag).set_child(Some(&icon));
    });
    row.add_controller(source);
}

fn item_for(label: &str, action: &str, id: &str) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label), None);
    item.set_action_and_target_value(Some(action), Some(&id.to_variant()));
    item
}

fn group_menu(group: &Group) -> gio::Menu {
    let toggle = if group.collapsed {
        "Expandir"
    } else {
        "Recolher"
    };
    let menu = gio::Menu::new();
    for (label, action) in [
        ("Novo terminal no grupo", "win.new-in-group"),
        ("Renomear grupo", "win.rename-group"),
        (toggle, "win.toggle-group"),
        ("Apagar grupo", "win.delete-group"),
    ] {
        menu.append_item(&item_for(label, action, &group.id));
    }
    menu
}

/// Cada terminal foi confirmado, e nenhum passou a processar depois disso.
fn is_covered(doomed: &[Doomed], confirmed: &[Doomed]) -> bool {
    doomed.iter().all(|(id, busy)| {
        confirmed
            .iter()
            .any(|(other, was_busy)| other == id && (*was_busy || !busy))
    })
}

fn describe_alert(outcome: Outcome, total: usize) -> String {
    match (outcome, total) {
        (Outcome::Waiting, 1) => "1 agente esperando você".into(),
        (Outcome::Waiting, _) => format!("{total} agentes esperando você"),
        (Outcome::Done, 1) => "1 tarefa concluída, não vista".into(),
        (Outcome::Done, _) => format!("{total} tarefas concluídas, não vistas"),
        (Outcome::Failed(_), 1) => "1 tarefa com erro, não vista".into(),
        (Outcome::Failed(_), _) => format!("{total} tarefas com erro, não vistas"),
    }
}

fn describe(doomed: &[Doomed]) -> String {
    let busy = doomed.iter().filter(|(_, busy)| *busy).count();
    let closing = match doomed.len() {
        1 => "1 terminal será encerrado".into(),
        total => format!("{total} terminais serão encerrados"),
    };
    let processing = match busy {
        0 => "nenhum está processando".into(),
        1 => "1 está processando".into(),
        busy => format!("{busy} estão processando"),
    };
    format!("{closing}, e {processing}.")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doomed(items: &[(&str, bool)]) -> Vec<Doomed> {
        let item = |(id, busy): &(&str, bool)| (id.to_string(), *busy);
        items.iter().map(item).collect()
    }

    #[test]
    fn descreve_no_singular_e_no_plural() {
        let text = |busy: &[bool]| {
            let items: Vec<_> = busy.iter().map(|busy| ("a", *busy)).collect();
            describe(&doomed(&items))
        };
        assert_eq!(
            text(&[false]),
            "1 terminal será encerrado, e nenhum está processando."
        );
        assert_eq!(
            text(&[true]),
            "1 terminal será encerrado, e 1 está processando."
        );
        assert_eq!(
            text(&[true, false, true]),
            "3 terminais serão encerrados, e 2 estão processando."
        );
    }

    #[test]
    fn so_pergunta_de_novo_se_ha_mais_a_perder() {
        let confirmed = doomed(&[("a", false), ("b", true)]);
        let covered = |now: &[(&str, bool)]| is_covered(&doomed(now), &confirmed);
        assert!(covered(&[("a", false), ("b", true)]));
        assert!(covered(&[("a", false), ("b", false)]), "tarefa terminou");
        assert!(covered(&[("a", false)]), "terminal terminou");
        assert!(covered(&[]));
        assert!(!covered(&[("a", true)]), "tarefa começou");
        assert!(!covered(&[("c", false)]), "terminal surgiu");
        assert!(!is_covered(&confirmed, &[]), "nada foi confirmado");
        assert!(is_covered(&[], &[]), "grupo vazio");
    }
}
