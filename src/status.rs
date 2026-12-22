//! Estado do shell de cada terminal, gravado por `assets/shell/integration.sh`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::alert::LONG_TASK;

pub const DIR: &str = "status";
/// Variável com o caminho do arquivo. A integração a tira do ambiente ao carregar.
pub const VARIABLE: &str = "SURUBASH_STATUS";

/// Os instantes contam desde que a máquina ligou, como em `/proc/uptime`. Assim o
/// ajuste do relógio não afeta o cronômetro, e o tempo suspenso também conta.
#[derive(Debug, Default, PartialEq)]
pub struct Status {
    pub running: Option<Running>,
    /// Último comando terminado. Continua aqui enquanto o próximo roda.
    pub last: Option<Finished>,
}

/// O texto do comando tem até 200 caracteres, em uma linha, e fica vazio quando o
/// shell não o informa.
#[derive(Debug, PartialEq)]
pub struct Running {
    pub start: Duration,
    pub command: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Finished {
    pub start: Duration,
    pub end: Duration,
    pub code: i32,
    pub command: String,
}

impl Finished {
    pub fn duration(&self) -> Duration {
        self.end.saturating_sub(self.start)
    }
}

impl Status {
    /// `None` quando não há como saber: outro shell, sem a integração, está em uso.
    pub fn read(dir: &Path, id: &str) -> Option<Self> {
        let content = fs::read(path(dir, id)).ok()?;
        let (pid, status) = parse(&String::from_utf8_lossy(&content))?;
        (has_integration(pid) && !has_nested_shell(pid)).then_some(status)
    }
}

/// Última tarefa longa terminada, mesmo que comandos curtos tenham rodado depois. Vale
/// ainda que o shell não exista mais. `None` se não há um estado completo no arquivo.
pub fn last_long(dir: &Path, id: &str) -> Option<Option<Finished>> {
    let content = fs::read(path(dir, id)).ok()?;
    parse_long(&String::from_utf8_lossy(&content))
}

/// Início do comando atual, como o shell o gravou, ainda que o shell não exista mais.
pub fn running_since(dir: &Path, id: &str) -> Option<String> {
    let content = fs::read(path(dir, id)).ok()?;
    let content = String::from_utf8_lossy(&content);
    let start = content.strip_suffix('\n')?.split('\x1f').nth(1)?;
    (!start.is_empty()).then(|| start.to_owned())
}

pub fn path(dir: &Path, id: &str) -> PathBuf {
    dir.join(DIR).join(id)
}

/// Tempo desde que a máquina ligou.
pub fn now() -> Duration {
    let uptime = fs::read_to_string("/proc/uptime").unwrap_or_default();
    let seconds = uptime.split(' ').next().and_then(instant);
    seconds.unwrap_or_default()
}

fn instant(text: &str) -> Option<Duration> {
    Duration::try_from_secs_f64(text.parse().ok()?).ok()
}

/// Uma linha com sete campos: processo do shell, início e texto do comando atual,
/// e início, fim, código e texto do último. Sem o fim de linha, a gravação ainda
/// está em curso.
fn parse(content: &str) -> Option<(u32, Status)> {
    let fields: Vec<&str> = content.strip_suffix('\n')?.split('\x1f').collect();
    let [pid, start, command, last @ ..] = fields.as_slice() else {
        return None;
    };
    let running = instant(start).map(|start| Running {
        start,
        command: command.trim().to_owned(),
    });
    let last = finished(last);
    Some((pid.parse().ok()?, Status { running, last }))
}

/// Os campos 8 a 11 só existem depois da primeira tarefa longa e só têm um traço se
/// ela foi uma sessão do Claude, que avisa a cada turno. Um shell aberto por uma
/// versão anterior do programa nunca os grava, e nele só resta o último comando.
fn parse_long(content: &str) -> Option<Option<Finished>> {
    let fields: Vec<&str> = content.strip_suffix('\n')?.split('\x1f').collect();
    let last = fields.get(3..)?;
    let long = match last.get(4..) {
        None | Some([]) => finished(last),
        Some(long) => finished(long),
    };
    Some(long.filter(|task| task.duration() >= LONG_TASK))
}

/// Tira o processo do shell e o comando em execução, que não valem depois que a máquina
/// reinicia. O que já terminou fica: os dois instantes são da mesma contagem.
pub fn without_shell(content: &str) -> String {
    let ended = content
        .ends_with('\n')
        .then(|| content.splitn(4, '\x1f').nth(3));
    let ended = ended.flatten();
    ended.map_or_else(String::new, |ended| format!("\x1f\x1f\x1f{ended}"))
}

fn finished(fields: &[&str]) -> Option<Finished> {
    let [start, end, code, command, ..] = fields else {
        return None;
    };
    Some(Finished {
        start: instant(start)?,
        end: instant(end)?,
        code: code.parse().ok()?,
        command: command.trim().to_owned(),
    })
}

/// O ambiente em `/proc` é o do início do programa. A variável some quando o shell é
/// trocado por outro (`exec zsh`), que não avisaria o fim do comando.
fn has_integration(pid: u32) -> bool {
    let environ = fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
    let prefix = format!("{VARIABLE}=");
    environ
        .split(|byte| *byte == 0)
        .any(|var| var.starts_with(prefix.as_bytes()))
}

/// Um shell aberto dentro do shell fica parado no próprio prompt, embora para o de
/// fora seja um comando em execução.
fn has_nested_shell(pid: u32) -> bool {
    let terminal = fs::read_link(format!("/proc/{pid}/fd/0")).ok();
    let children = fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"));
    children
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|child| child.parse().ok())
        .any(|child: u32| {
            let cmdline = fs::read(format!("/proc/{child}/cmdline")).unwrap_or_default();
            is_interactive_shell(&String::from_utf8_lossy(&cmdline))
                // `curl … | sh` lê os comandos de outro lugar.
                && fs::read_link(format!("/proc/{child}/fd/0")).ok() == terminal
                // Um subshell, como `(make)`, é uma cópia deste e mantém o ambiente.
                && !has_integration(child)
        })
}

/// Recebe `/proc/<pid>/cmdline`. Um shell com um script ou com `-c 'comando'` tem um
/// argumento que não é opção.
fn is_interactive_shell(cmdline: &str) -> bool {
    let mut args = cmdline.trim_end_matches('\0').split('\0');
    let program = args.next().unwrap_or_default();
    let name = program.rsplit('/').next().unwrap_or_default();
    let shells = ["sh", "bash", "zsh", "fish", "dash", "ksh"];
    shells.contains(&name.trim_start_matches('-')) && args.all(|arg| arg.starts_with('-'))
}

/// `7:05` ou `1:02:03`.
pub fn clock(elapsed: Duration) -> String {
    let total = elapsed.as_secs();
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if hours == 0 {
        return format!("{minutes}:{seconds:02}");
    }
    format!("{hours}:{minutes:02}:{seconds:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn le_o_comando_atual_e_o_ultimo() {
        let status = |line: &str| parse(line).map(|(_, status)| status);
        let last = Finished {
            start: SECOND,
            end: SECOND * 3,
            code: 130,
            command: "make  test".into(),
        };
        assert_eq!(last.duration(), SECOND * 2);
        let running = Running {
            start: SECOND * 5,
            command: String::new(),
        };
        let both = Status {
            running: Some(running),
            last: Some(last),
        };
        let line = "7\x1f5.00\x1f\x1f1.00\x1f3.00\x1f130\x1fmake  test \n";
        assert_eq!(parse(line), Some((7, both)));
        let idle = "7\x1f\x1f\x1f\x1f\x1f\x1f\n";
        assert_eq!(status(idle), Some(Status::default()));
        // Gravação em curso, arquivo novo e conteúdo estranho.
        for content in [&line[..line.len() - 1], "", "\n", "x\x1f1\x1f\x1f\n"] {
            assert_eq!(parse(content), None);
        }
        let invalid = "7\x1fNaN\x1f\x1f-1\x1finf\x1fx\x1f\n";
        assert_eq!(status(invalid), Some(Status::default()));
    }

    #[test]
    fn le_a_ultima_tarefa_longa() {
        let code = |line: &str| parse_long(line).map(|task| task.map(|task| task.code));
        assert_eq!(code("7\x1f\x1f\x1f\x1f\x1f\x1f\n"), Some(None));
        let short = "7\x1f\x1f\x1f1.00\x1f3.00\x1f1\x1fls";
        assert_eq!(code(&format!("{short}\n")), Some(None));
        let both = format!("{short}\x1f1.00\x1f11.00\x1f2\x1f\n");
        assert_eq!(code(&both), Some(Some(2)));
        // Os campos novos não atrapalham a leitura do último comando.
        assert_eq!(parse(&both), parse(&format!("{short}\n")));
        let old = "7\x1f\x1f\x1f1.00\x1f11.00\x1f3\x1fmake\n";
        assert_eq!(code(old), Some(Some(3)), "formato anterior");
        let agent = "7\x1f\x1f\x1f1.00\x1f60.00\x1f0\x1fclaude\x1f-\n";
        assert_eq!(code(agent), Some(None), "sessão do Claude");
        for partial in ["", "\n", &both[..both.len() - 1]] {
            assert_eq!(code(partial), None);
        }
    }

    #[test]
    fn sem_o_shell_so_resta_o_que_terminou() {
        let ended = "1.00\x1f11.00\x1f2\x1fmake\x1f1.00\x1f11.00\x1f2\x1fmake\n";
        let clean = without_shell(&format!("7\x1f90.00\x1fvim\x1f{ended}"));
        assert_eq!(clean, format!("\x1f\x1f\x1f{ended}"));
        assert_eq!(parse(&clean), None);
        assert_eq!(parse_long(&clean).unwrap().unwrap().code, 2);
        for partial in ["", "\n", "7\x1f90.00\x1fvim\x1f1.00"] {
            assert_eq!(without_shell(partial), "");
        }
    }

    #[test]
    fn reconhece_um_shell_interativo() {
        for shell in ["bash\0", "-zsh\0", "/usr/bin/fish\0-l\0", "sh\0--norc\0"] {
            assert!(is_interactive_shell(shell), "{shell:?}");
        }
        for other in [
            "",
            "bash\0x.sh\0",
            "sh\0-c\0make\0",
            "bash\0-lc\0a\0",
            "ssh\0",
        ] {
            assert!(!is_interactive_shell(other), "{other:?}");
        }
    }

    #[test]
    fn mostra_o_tempo_com_segundos() {
        let clock = |seconds: f64| clock(Duration::from_secs_f64(seconds));
        assert_eq!(clock(0.4), "0:00");
        assert_eq!(clock(7.99), "0:07");
        assert_eq!(clock(754.0), "12:34");
        assert_eq!(clock(3600.0 * 26.0 + 61.0), "26:01:01");
        assert!(now() > Duration::ZERO);
    }
}
