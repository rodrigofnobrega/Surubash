//! Cores do programa, claras ou escuras conforme a preferência do sistema. Ver DESIGN.md.

use gtk4::prelude::*;
use gtk4::{gdk, glib};
use vte4::prelude::*;

const BASE: &str = include_str!("../assets/theme/base.css");
const COLOR_SCHEME: &str = "gtk-interface-color-scheme";
const PREFER_DARK: &str = "gtk-application-prefer-dark-theme";

struct Theme {
    colors: &'static str,
    ansi: [&'static str; 16],
}

const LIGHT: Theme = Theme {
    colors: include_str!("../assets/theme/claro.css"),
    ansi: [
        "#17213A", "#B3261E", "#17703F", "#805600", "#1B4FB5", "#8A2F91", "#0B6A78", "#4F5D7A",
        "#66718A", "#C4371F", "#1F7F3A", "#8F6100", "#2F63D1", "#A03FA8", "#0F7685", "#8A93A6",
    ],
};

const DARK: Theme = Theme {
    colors: include_str!("../assets/theme/escuro.css"),
    ansi: [
        "#5C6475", "#F0806F", "#6FCB95", "#E0B341", "#7FA4F2", "#CF93E0", "#5EC4CF", "#C9CFDB",
        "#8C95A8", "#FF9F90", "#8FE6B4", "#FFCF4A", "#A6C0F8", "#E2B0EF", "#86DDE6", "#F5F7FB",
    ],
};

impl Theme {
    fn current(settings: &gtk4::Settings) -> &'static Self {
        if prefers_dark(settings) {
            &DARK
        } else {
            &LIGHT
        }
    }

    /// Valor de um `@define-color` do tema.
    fn color(&self, name: &str) -> &'static str {
        let mut lines = self.colors.lines();
        lines
            .find_map(|line| {
                let color = line.strip_prefix("@define-color ")?.strip_prefix(name)?;
                color.strip_prefix(' ')?.strip_suffix(';')
            })
            .expect("cor definida no tema")
    }
}

/// O GTK 4.20 passou a ler a preferência do portal do sistema. Antes dele, o KDE a
/// informa pelo `settings.ini`. O CSS só aceita `prefers-color-scheme` desde o 4.20.
fn prefers_dark(settings: &gtk4::Settings) -> bool {
    let scheme = settings
        .find_property(COLOR_SCHEME)
        .map(|_| settings.property_value(COLOR_SCHEME));
    let scheme = scheme
        .as_ref()
        .and_then(|value| glib::EnumValue::from_value(value))
        .map(|(_, value)| value.nick().to_owned());
    match scheme.as_deref() {
        Some("dark") => true,
        Some("light") => false,
        _ => settings.is_gtk_application_prefer_dark_theme(),
    }
}

pub fn load() {
    let (Some(display), Some(settings)) = (gdk::Display::default(), gtk4::Settings::default())
    else {
        return;
    };
    // O tema do sistema mudaria medidas e cores que o DESIGN.md define.
    settings.set_gtk_theme_name(Some("Default"));
    let css = gtk4::CssProvider::new();
    follow(&settings, &css, |css, theme| {
        css.load_from_data(&format!("{}{BASE}", theme.colors));
    });
    gtk4::style_context_add_provider_for_display(
        &display,
        &css,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

pub fn paint(terminal: &vte4::Terminal) {
    if let Some(settings) = gtk4::Settings::default() {
        follow(&settings, terminal, paint_with);
    }
}

fn paint_with(terminal: &vte4::Terminal, theme: &Theme) {
    let palette = theme.ansi.map(rgba);
    let palette: Vec<&gdk::RGBA> = palette.iter().collect();
    let (text, glaze) = (rgba(theme.color("text")), rgba(theme.color("glaze")));
    terminal.set_colors(Some(&text), Some(&glaze), &palette);
    terminal.set_color_cursor(Some(&rgba(theme.color("accent"))));
    terminal.set_color_cursor_foreground(Some(&rgba(theme.color("accent_text"))));
}

/// Aplica o tema a `target` agora e a cada mudança da preferência do sistema.
fn follow<T: IsA<glib::Object>>(settings: &gtk4::Settings, target: &T, apply: fn(&T, &Theme)) {
    apply(target, Theme::current(settings));
    for property in [COLOR_SCHEME, PREFER_DARK] {
        if settings.find_property(property).is_none() {
            continue;
        }
        let weak = target.downgrade();
        let handler = settings.connect_notify_local(Some(property), move |settings, _| {
            if let Some(target) = weak.upgrade() {
                apply(&target, Theme::current(settings));
            }
        });
        // As configurações duram mais que o terminal.
        let settings = settings.clone();
        let handler = std::cell::Cell::new(Some(handler));
        target.add_weak_ref_notify_local(move || {
            if let Some(handler) = handler.take() {
                settings.disconnect(handler);
            }
        });
    }
}

fn rgba(color: &str) -> gdk::RGBA {
    gdk::RGBA::parse(color).expect("cor válida")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Texto e fundo usados juntos em base.css.
    const TEXT_PAIRS: [(&str, &[&str]); 18] = [
        (
            "text",
            &[
                "glaze",
                "glaze_raised",
                "glaze_sunken",
                "glaze_hover",
                "glaze_line",
            ],
        ),
        (
            "text_muted",
            &["glaze", "glaze_raised", "glaze_sunken", "glaze_hover"],
        ),
        ("accent", &["glaze", "glaze_sunken"]),
        ("accent_text", &["accent", "accent_hover"]),
        ("running", &["glaze"]),
        ("waiting", &["glaze"]),
        ("waiting_text", &["waiting"]),
        ("done", &["glaze"]),
        ("failed", &["glaze", "glaze_sunken"]),
        ("failed_text", &["failed"]),
        ("wall_text", &["wall", "wall_deep", "wall_hover"]),
        ("wall_muted", &["wall", "wall_deep", "wall_hover"]),
        ("wall_running", &["wall", "wall_hover"]),
        ("wall_waiting", &["wall", "wall_hover"]),
        ("wall_waiting_text", &["wall_waiting"]),
        ("wall_done", &["wall", "wall_hover"]),
        ("wall_failed", &["wall", "wall_hover"]),
        ("wall_failed_text", &["wall_failed"]),
    ];

    fn luminance(color: &str) -> f32 {
        let color = rgba(color);
        let linear = |value: f32| match value {
            value if value <= 0.04045 => value / 12.92,
            value => ((value + 0.055) / 1.055).powf(2.4),
        };
        0.2126 * linear(color.red())
            + 0.7152 * linear(color.green())
            + 0.0722 * linear(color.blue())
    }

    fn contrast(first: &str, second: &str) -> f32 {
        let (first, second) = (luminance(first), luminance(second));
        (first.max(second) + 0.05) / (first.min(second) + 0.05)
    }

    #[test]
    fn texts_meet_wcag_aa_in_both_themes() {
        for theme in [LIGHT, DARK] {
            for (text, backgrounds) in TEXT_PAIRS {
                for background in backgrounds {
                    let ratio = contrast(theme.color(text), theme.color(background));
                    assert!(ratio >= 4.5, "{text} sobre {background}: {ratio:.2}");
                }
            }
            let field = contrast(theme.color("field_line"), theme.color("glaze"));
            assert!(field >= 3.0, "borda dos campos: {field:.2}");
        }
    }

    /// O tom que se confunde com o fundo (0 no escuro, 15 no claro) também serve de
    /// fundo para outros textos, então basta 3:1.
    #[test]
    fn ansi_colors_are_legible_on_the_terminal() {
        for (theme, extreme) in [(LIGHT, 15), (DARK, 0)] {
            for (index, color) in theme.ansi.iter().enumerate() {
                let minimum = if index == extreme { 3.0 } else { 4.5 };
                let ratio = contrast(color, theme.color("glaze"));
                assert!(ratio >= minimum, "cor {index}: {ratio:.2}");
            }
        }
    }
}
