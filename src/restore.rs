//! Volta dos terminais que terminaram sem que ninguém os encerrasse: a máquina
//! desligou, a sessão do usuário acabou ou o servidor tmux caiu.

use std::fs;
use std::io::{self, Write};
use std::iter::Peekable;
use std::path::{Path, PathBuf};
use std::str::Chars;
use std::time::Duration;

use crate::{agent, alert, launcher, session, status};

/// Pasta de cada terminal, com os bytes do caminho e nada mais.
pub const FOLDERS: &str = "folder";
/// O que será mostrado acima do shell novo. O arquivo some depois de aparecer no tmux.
pub const DIR: &str = "restore";
/// Terminais cujo shell terminou por conta própria. Gravado por `assets/tmux.conf`.
pub const ENDED: &str = "ended";

/// Iguais ao limite de rolagem do tmux e ao bastante para ele com linhas longas.
const MAX_LINES: usize = 10_000;
const MAX_BYTES: usize = 4 * 1024 * 1024;

const SEPARATOR: &str =
    "\x1b[0;2m── Terminal restaurado: o que está acima é o histórico anterior ──\x1b[0m\n";

/// Prepara a volta de um terminal sem sessão no tmux. `attach_command` faz o resto.
pub fn prepare(dir: &Path, id: &str) -> io::Result<()> {
    let history = fs::read(dir.join("history").join(id)).unwrap_or_default();
    let mut text = sanitize(&String::from_utf8_lossy(&history));
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(SEPARATOR);
    // Antes de o estado do shell ser descartado: é ele que diz o que estava aberto.
    match agent::suspend(dir, id) {
        Ok(None) => {}
        Ok(Some(reason)) => text.push_str(&not_resumed(reason)),
        Err(error) => text.push_str(&not_resumed(&error.to_string())),
    }
    // Sem a integração do shell, não há arquivo de estado.
    let path = status::path(dir, id);
    if let Ok(old) = fs::read(&path) {
        let ended = status::without_shell(&String::from_utf8_lossy(&old));
        session::write_private(&path, ended.as_bytes())?;
    }
    session::private_file()
        .write(true)
        .truncate(true)
        .open(dir.join(DIR).join(id))?
        .write_all(text.as_bytes())
}

fn not_resumed(reason: &str) -> String {
    format!("A conversa do Claude não foi retomada: {reason}.\n")
}

/// Comando do terminal restaurado, que vira o comando `shell` depois de mostrar o
/// histórico. O caminho da pasta salva não passa por argumentos, porque o tmux e o
/// `systemd-run` interpretam `;` e `$` neles.
pub fn command(dir: &Path, id: &str, shell: Vec<String>) -> Vec<String> {
    let script = dir.join("shell/restore.sh").display().to_string();
    let mut argv = vec!["sh".into(), script, dir.display().to_string(), id.into()];
    argv.extend(shell);
    argv
}

pub fn is_prepared(dir: &Path, id: &str) -> bool {
    dir.join(DIR).join(id).exists()
}

/// O histórico antigo ainda pode não estar inteiro no tmux. O prazo evita que um
/// arquivo esquecido impeça o salvamento para sempre.
pub fn is_running(dir: &Path, id: &str) -> bool {
    let modified = fs::metadata(dir.join(DIR).join(id)).and_then(|file| file.modified());
    let age = modified.ok().and_then(|time| time.elapsed().ok());
    age.is_some_and(|age| age < Duration::from_secs(60))
}

/// Só um fim voluntário, como `exit`, tira o terminal da lista para sempre.
pub fn has_ended(dir: &Path, id: &str) -> bool {
    dir.join(ENDED).join(id).exists()
}

/// Tudo o que é gravado sobre um terminal, fora de `state.json`.
pub fn files(dir: &Path, id: &str) -> Vec<PathBuf> {
    let subs = [status::DIR, "history", FOLDERS, DIR, ENDED, alert::DIR];
    let agent = [agent::DIR, agent::RESUME, launcher::DIR];
    let files = subs.into_iter().chain(agent);
    files
        .map(|sub| dir.join(sub).join(id))
        .chain([alert::seen_path(dir, &alert::agent_key(id))])
        .collect()
}

/// As últimas linhas que cabem nos limites, sem o espaço vazio do fim da tela.
pub fn tail(text: &[u8]) -> &[u8] {
    let text = text.trim_ascii_end();
    let is_break = |&(_, byte): &(usize, &u8)| *byte == b'\n';
    let breaks = text.iter().enumerate().rev().filter(is_break);
    let by_lines = breaks.map(|(index, _)| index + 1).nth(MAX_LINES - 1);
    let start = by_lines.unwrap_or_default();
    let Some(excess) = text.len().checked_sub(MAX_BYTES) else {
        return &text[start..];
    };
    // Uma linha maior que o limite é cortada no meio.
    let line = text[excess..].iter().position(|byte| *byte == b'\n');
    &text[start.max(excess + line.map_or(0, |index| index + 1))..]
}

/// Deixa só texto, quebras de linha, tabulações, cores e estilos. O arquivo pode ter
/// sido alterado, e o terminal obedeceria às outras sequências.
// ponytail: molduras do conjunto de caracteres alternativo (ACS) viram letras; traduzir
// para Unicode se aparecerem fora da tela alternativa.
fn sanitize(text: &str) -> String {
    let mut clean = String::with_capacity(text.len());
    let mut chars = text.trim_end().chars().peekable();
    while let Some(char) = chars.next() {
        match char {
            '\x1b' => clean.extend(style(&mut chars)),
            '\n' | '\t' => clean.push(char),
            _ if char.is_control() => {}
            _ => clean.push(char),
        }
    }
    clean
}

/// Consome uma sequência de escape e a devolve se for de cor ou estilo.
fn style(chars: &mut Peekable<Chars>) -> Option<String> {
    match chars.next_if(|char| !char.is_control())? {
        '[' => {
            let mut params = String::new();
            while let Some(char) = chars.next_if(|char| (' '..='?').contains(char)) {
                params.push(char);
            }
            let end = chars.next_if(|char| ('@'..='~').contains(char))?;
            let is_plain = params
                .chars()
                .all(|char| char.is_ascii_digit() || ";:".contains(char));
            (end == 'm' && is_plain).then(|| format!("\x1b[{params}m"))
        }
        // Textos para o terminal, como títulos e links, vão até BEL ou `ESC \`.
        ']' | 'P' | 'X' | '^' | '_' => {
            while let Some(char) = chars.next_if(|char| *char != '\n') {
                if char == '\x07' || (char == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                    break;
                }
            }
            None
        }
        ' '..='/' => {
            while chars.next_if(|char| (' '..='/').contains(char)).is_some() {}
            chars.next_if(|char| ('0'..='~').contains(char));
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn so_cores_e_estilos_chegam_ao_terminal() {
        let kept = "\x1b[1;38:2::1:2:3mcor\x1b[0m ção\n\t─ fim";
        assert_eq!(sanitize(&format!("{kept}\n \n\n")), kept);
        for (text, expected) in [
            ("a\x1b]0;titulo\x07b", "ab"),
            ("a\x1b]52;c;cm0=\x1b\\b", "ab"),
            ("\x1b]8;;http://x\x1b\\link\x1b]8;;\x1b\\", "link"),
            ("a\x1bPtmux;\x1b\x1b[c\x1b\\b", "ab"),
            ("a\x1b[2J\x1b[6n\x1b[?1049h\x1b[>4;2m\x1b[1 qb", "ab"),
            ("a\x1b(0b\x1bcc\x1b=d", "abcd"),
            ("a\r\x08\x07\x0e\u{9b}6nb", "a6nb"),
            ("a\x1b]sem fim\nb", "a\nb"),
            ("a\x1b", "a"),
            ("a\x1b[31", "a"),
        ] {
            assert_eq!(sanitize(text), expected, "{text:?}");
        }
    }

    #[test]
    fn guarda_o_fim_dentro_dos_limites() {
        assert_eq!(tail(b"a\n\nb \n \n\n"), b"a\n\nb");
        assert_eq!(tail(b"\n\n"), b"");
        let lines: String = (0..MAX_LINES + 5).map(|n| format!("{n}\n")).collect();
        let kept = String::from_utf8(tail(lines.as_bytes()).to_vec()).unwrap();
        assert_eq!(kept.lines().count(), MAX_LINES);
        assert!(kept.starts_with("5\n6\n"));

        let long = format!("{}\n", "x".repeat(MAX_BYTES / 4 - 1)).repeat(6);
        let kept = tail(long.as_bytes());
        assert!(kept.len() <= MAX_BYTES && kept.len() > MAX_BYTES / 2);
        assert_eq!(kept.len() % (MAX_BYTES / 4), MAX_BYTES / 4 - 1);
        assert_eq!(tail(&vec![b'x'; MAX_BYTES + 9]).len(), MAX_BYTES);
    }
}
