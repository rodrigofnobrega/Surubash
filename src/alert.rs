//! Decide quando o fim de uma tarefa merece aviso e lembra o que a pessoa já viu.

use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{fs, io};

use crate::session;
use crate::status::Finished;

pub const DIR: &str = "seen";
/// `assets/shell/integration.sh` usa o mesmo limite para guardar a última tarefa longa.
pub const LONG_TASK: Duration = Duration::from_secs(10);
/// 128 mais o sinal: Ctrl+C e Ctrl+Z.
const STOPPED_BY_USER: [i32; 2] = [130, 148];

/// A regra única dos avisos de fim. `in_focus` quer dizer que a pessoa tem o terminal
/// à vista: ele está selecionado e a janela está ativa.
pub fn is_due(duration: Duration, in_focus: bool) -> bool {
    duration >= LONG_TASK && !in_focus
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    /// O Claude espera uma resposta. Não é um fim, mas é mostrado no mesmo lugar.
    Waiting,
    Done,
    Failed(i32),
}

impl Outcome {
    /// `None` se a própria pessoa interrompeu ou suspendeu o comando.
    fn of(code: i32) -> Option<Self> {
        match code {
            0 => Some(Self::Done),
            code if STOPPED_BY_USER.contains(&code) => None,
            code => Some(Self::Failed(code)),
        }
    }

    pub fn class(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Failed(_) => "failed",
        }
    }

    /// Texto do ladrilho. A figura de concluída já diz tudo.
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Waiting => "?",
            Self::Done => "",
            Self::Failed(_) => "!",
        }
    }

    pub fn note(self) -> String {
        match self {
            Self::Waiting => "espera".into(),
            Self::Done => "feito".into(),
            Self::Failed(code) => format!("erro {code}"),
        }
    }
}

/// O que um grupo recolhido mostra sobre os terminais dele: prevalece quem espera a
/// pessoa e, depois, o erro. Devolve
/// também quantos terminais estão nesse estado.
pub fn summary(outcomes: &[Outcome]) -> Option<(Outcome, usize)> {
    let worst = outcomes.iter().min_by_key(|outcome| match outcome {
        Outcome::Waiting => 0,
        Outcome::Failed(_) => 1,
        Outcome::Done => 2,
    })?;
    let same = outcomes.iter().filter(|item| item.class() == worst.class());
    Some((*worst, same.count()))
}

/// Acompanha a última tarefa longa de um terminal.
#[derive(Default)]
pub struct Tracker {
    /// O arquivo de estado já foi lido por inteiro uma vez.
    started: bool,
    task: Option<Finished>,
    highlight: Option<Outcome>,
}

#[derive(Debug, PartialEq)]
pub enum Change {
    /// Terminou com o programa fechado: só destaque.
    Highlight,
    /// Terminou agora: destaque e notificação.
    Notify(Finished, Outcome),
    /// A pessoa viu a tarefa terminar.
    Seen,
}

impl Tracker {
    pub fn highlight(&self) -> Option<Outcome> {
        self.highlight
    }

    /// Recebe a última tarefa longa gravada pelo shell. A mesma tarefa só conta uma vez.
    pub fn update(
        &mut self,
        task: Option<Finished>,
        in_focus: bool,
        is_seen: impl Fn(&Finished) -> bool,
    ) -> Option<Change> {
        let is_first = !std::mem::replace(&mut self.started, true);
        let task = task.filter(|task| self.task.as_ref() != Some(task))?;
        self.task = Some(task.clone());
        let outcome = Outcome::of(task.code)?;
        if is_first && is_seen(&task) {
            return None;
        }
        if !is_due(task.duration(), in_focus) {
            self.highlight = None;
            return Some(Change::Seen);
        }
        self.highlight = Some(outcome);
        if is_first {
            return Some(Change::Highlight);
        }
        Some(Change::Notify(task, outcome))
    }

    /// Tira o destaque. Devolve se havia um.
    pub fn open(&mut self) -> bool {
        self.highlight.take().is_some()
    }

    /// Grava que a última tarefa já foi vista.
    pub fn save_seen(&self, dir: &Path, id: &str) -> io::Result<()> {
        let Some(task) = &self.task else {
            return Ok(());
        };
        session::write_private(&seen_path(dir, id), key(task).as_bytes())
    }
}

pub fn seen_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(DIR).join(id)
}

/// Os turnos do Claude têm o próprio registro de aviso visto em cada terminal.
pub fn agent_key(id: &str) -> String {
    format!("{id}.claude")
}

pub fn is_seen(dir: &Path, id: &str, task: &Finished) -> bool {
    fs::read_to_string(seen_path(dir, id)).is_ok_and(|seen| seen == key(task))
}

/// Os instantes recomeçam quando a máquina liga. Por isso só servem para dizer se é a
/// mesma tarefa, e nunca qual é a mais nova.
fn key(task: &Finished) -> String {
    format!("{} {}", task.start.as_millis(), task.end.as_millis())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(start: u64, end: u64, code: i32) -> Finished {
        Finished {
            start: Duration::from_secs(start),
            end: Duration::from_secs(end),
            code,
            command: "make".into(),
        }
    }

    #[test]
    fn avisa_so_tarefa_longa_fora_de_foco() {
        let millis = Duration::from_millis;
        assert!(is_due(millis(10_000), false));
        assert!(!is_due(millis(9_990), false));
        assert!(!is_due(millis(60_000), true));
    }

    #[test]
    fn o_shell_usa_o_mesmo_limite() {
        let script = include_str!("../assets/shell/integration.sh");
        let limit = format!("_surubash_long={} ", LONG_TASK.as_millis() / 10);
        assert!(script.contains(&limit));
    }

    #[test]
    fn avisa_cada_fim_uma_vez() {
        let mut tracker = Tracker::default();
        let mut update = |task, in_focus| tracker.update(task, in_focus, |_| false);
        assert_eq!(update(None, false), None);
        let notify = Change::Notify(task(5, 20, 2), Outcome::Failed(2));
        assert_eq!(update(Some(task(5, 20, 2)), false), Some(notify));
        assert_eq!(update(Some(task(5, 20, 2)), false), None);
        assert_eq!(update(Some(task(30, 50, 130)), false), None, "Ctrl+C");
        assert_eq!(tracker.highlight(), Some(Outcome::Failed(2)));
        assert!(tracker.open());
        assert!(!tracker.open());

        let mut update = |task, in_focus| tracker.update(task, in_focus, |_| false);
        assert_eq!(update(Some(task(60, 80, 0)), true), Some(Change::Seen));
        // Depois de religar a máquina, os instantes são menores.
        let notify = Change::Notify(task(1, 12, 0), Outcome::Done);
        assert_eq!(update(Some(task(1, 12, 0)), false), Some(notify));
    }

    #[test]
    fn ao_reabrir_destaca_sem_notificar_o_que_nao_foi_visto() {
        let dir = std::env::temp_dir().join(format!("surubash-seen-{}", std::process::id()));
        fs::create_dir_all(dir.join(DIR)).unwrap();
        let reopen = |task: Finished| {
            let mut tracker = Tracker::default();
            let change = tracker.update(Some(task), false, |task| is_seen(&dir, "a", task));
            (tracker, change)
        };
        let (mut tracker, change) = reopen(task(5, 20, 0));
        assert_eq!(change, Some(Change::Highlight));
        assert_eq!(tracker.highlight(), Some(Outcome::Done));
        assert!(tracker.open());
        tracker.save_seen(&dir, "a").unwrap();
        let (tracker, change) = reopen(task(5, 20, 0));
        assert_eq!((tracker.highlight(), change), (None, None));
        assert_eq!(reopen(task(1, 12, 1)).1, Some(Change::Highlight));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn no_grupo_o_erro_prevalece() {
        use Outcome::{Done, Failed};
        assert_eq!(summary(&[]), None);
        assert_eq!(summary(&[Done, Done]), Some((Done, 2)));
        assert_eq!(summary(&[Done, Failed(1), Failed(2)]), Some((Failed(1), 2)));
    }

    #[test]
    fn no_grupo_quem_espera_a_pessoa_prevalece_sobre_o_erro() {
        use Outcome::{Done, Failed, Waiting};
        let outcomes = [Done, Failed(1), Waiting, Failed(2)];
        assert_eq!(summary(&outcomes), Some((Waiting, 1)));
    }
}
