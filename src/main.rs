mod session;

use std::cell::Cell;
use std::ffi::OsStr;
use std::rc::Rc;
use std::time::Duration;
use std::{env, io};

use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use vte4::prelude::*;

const APP_ID: &str = "io.github.rodrigofnobrega.Surubash";
const SHIFT_ENTER: &[u8] = b"\x1b[13;2u";

fn main() -> io::Result<glib::ExitCode> {
    let dir = session::data_dir();
    session::install_assets(&dir)?;

    if env::args().nth(1).as_deref() == Some("--save") {
        session::save_loop(&dir)?;
        return Ok(glib::ExitCode::SUCCESS);
    }

    let app = gtk4::Application::builder().application_id(APP_ID).build();
    app.connect_activate(open_window);
    Ok(app.run_with_args::<&str>(&[]))
}

fn open_window(app: &gtk4::Application) {
    if let Some(window) = app.active_window() {
        window.present();
        return;
    }

    let count: u32 = env::var("SURUBASH_TERMINALS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1);
    let tabs = gtk4::Notebook::builder().show_tabs(count > 1).build();
    let window = gtk4::ApplicationWindow::builder()
        .application(app)
        .title("Surubash")
        .default_width(1000)
        .default_height(650)
        .child(&tabs)
        .build();

    let open = Rc::new(Cell::new(count));
    for number in 1..=count {
        let name = number.to_string();
        let terminal = new_terminal(&name);
        tabs.append_page(&terminal, Some(&gtk4::Label::new(Some(&name))));

        let (window, tabs, open) = (window.downgrade(), tabs.downgrade(), open.clone());
        terminal.connect_child_exited(move |terminal, _| {
            open.set(open.get() - 1);
            if let Some(tabs) = tabs.upgrade() {
                tabs.remove_page(tabs.page_num(terminal));
            }
            if let Some(window) = window.upgrade().filter(|_| open.get() == 0) {
                window.close();
            }
        });
    }

    window.present();
    if let Some(terminal) = tabs.nth_page(Some(0)) {
        terminal.grab_focus();
    }
}

fn new_terminal(name: &str) -> vte4::Terminal {
    let terminal = vte4::Terminal::builder()
        .hexpand(true)
        .vexpand(true)
        .scrollback_lines(0)
        .allow_hyperlink(true)
        .build();
    connect_keys(&terminal, name);
    connect_mouse(&terminal, name);

    let argv = match session::attach_command(&session::data_dir(), name) {
        Ok(argv) => argv,
        Err(error) => {
            show_error(&terminal, &error.to_string());
            return terminal;
        }
    };
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    let failed = terminal.clone();
    terminal.spawn_async(
        vte4::PtyFlags::DEFAULT,
        session::home().to_str(),
        &argv,
        &[],
        glib::SpawnFlags::SEARCH_PATH,
        || {},
        -1,
        gio::Cancellable::NONE,
        move |result| {
            if let Err(error) = result {
                show_error(&failed, &error.to_string());
            }
        },
    );
    terminal
}

fn show_error(terminal: &vte4::Terminal, message: &str) {
    terminal.feed(format!("Não foi possível abrir o terminal: {message}\r\n").as_bytes());
}

fn connect_keys(terminal: &vte4::Terminal, name: &str) {
    let keys = gtk4::EventControllerKey::new();
    keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let (target, name) = (terminal.downgrade(), name.to_owned());
    keys.connect_key_pressed(move |_, key, _, modifiers| {
        let Some(terminal) = target.upgrade() else {
            return glib::Propagation::Proceed;
        };
        let shift = gdk::ModifierType::SHIFT_MASK;
        let control_shift = shift | gdk::ModifierType::CONTROL_MASK;
        let pressed = modifiers & (control_shift | gdk::ModifierType::ALT_MASK);

        match key {
            // O VTE envia Shift+Enter como Enter. O tmux entende esta sequência e
            // a converte de volta em Enter para programas que não a pedem.
            gdk::Key::Return if pressed == shift => terminal.feed_child(SHIFT_ENTER),
            gdk::Key::C if pressed == control_shift => copy(&name, terminal.clipboard()),
            gdk::Key::V if pressed == control_shift => terminal.paste_clipboard(),
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    });
    terminal.add_controller(keys);
}

fn connect_mouse(terminal: &vte4::Terminal, name: &str) {
    let mouse = gtk4::EventControllerLegacy::new();
    mouse.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let (target, name) = (terminal.downgrade(), name.to_owned());
    mouse.connect_event(move |_, event| {
        let (Some(terminal), Some(button)) =
            (target.upgrade(), event.downcast_ref::<gdk::ButtonEvent>())
        else {
            return glib::Propagation::Proceed;
        };
        match (event.event_type(), button.button()) {
            (gdk::EventType::ButtonPress, gdk::BUTTON_MIDDLE) => {
                terminal.paste_primary();
                glib::Propagation::Stop
            }
            (gdk::EventType::ButtonRelease, gdk::BUTTON_PRIMARY) => {
                let (name, primary) = (name.clone(), terminal.primary_clipboard());
                // ponytail: espera fixa até o tmux processar o clique; trocar por um
                // aviso do tmux se a seleção primária falhar em máquina lenta.
                glib::timeout_add_local_once(Duration::from_millis(50), move || {
                    copy(&name, primary)
                });
                glib::Propagation::Proceed
            }
            _ => glib::Propagation::Proceed,
        }
    });
    terminal.add_controller(mouse);
}

/// A seleção pertence ao tmux, não ao VTE, e o VTE ignora OSC 52. Por isso o
/// texto é lido do tmux e colocado na área de transferência pela interface.
fn copy(name: &str, clipboard: gdk::Clipboard) {
    let target = format!("={name}:");
    let script = format!("send -t '{target}' -X copy-selection-no-clear ; save-buffer -");
    let argv = [
        "tmux",
        "-L",
        session::SOCKET,
        "if",
        "-F",
        "-t",
        &target,
        "#{selection_present}",
        &script,
    ]
    .map(OsStr::new);
    let Ok(process) = gio::Subprocess::newv(&argv, gio::SubprocessFlags::STDOUT_PIPE) else {
        return;
    };
    process.communicate_utf8_async(None, gio::Cancellable::NONE, move |result| {
        if let Ok((Some(text), _)) = result
            && !text.is_empty()
        {
            clipboard.set_text(&text);
        }
    });
}
