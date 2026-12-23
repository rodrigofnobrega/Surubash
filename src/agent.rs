//! Estado do Claude de cada terminal, gravado pelos hooks que `launcher` passa a ele.

use std::collections::hash_map::DefaultHasher;
use std::env;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::alert::LONG_TASK;
use crate::context::Context;
use crate::status::{self, Finished, Status, now};
use crate::{restore, session};

pub const DIR: &str = "agent";
/// Conversa a retomar quando a pessoa abrir o terminal restaurado.
pub const RESUME: &str = "resume";
/// Processo do Claude. Só ele e os hooks dele recebem esta variável.
pub const PROCESS: &str = "SURUBASH_CLAUDE";
pub const TERMINAL: &str = "SURUBASH_TERMINAL";
pub const DATA: &str = "SURUBASH_DATA";
const NAME: &str = "Claude";
/// Nestes pedidos, o `PostToolUse` chega logo depois da resposta. Neles também se digita
/// texto, e um número não quer dizer que a pessoa respondeu.
const QUESTIONS: [&str; 2] = ["AskUserQuestion", "ExitPlanMode"];

/// O arquivo é criado e apagado pelo programa, como o de `status`. Os instantes contam
/// desde que a máquina ligou.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Agent {
    process: Option<Process>,
    /// Início do comando do shell que está com o Claude, como o shell o gravou. Com ele,
    /// `assets/shell/integration.sh` sabe que não é uma tarefa longa comum.
    command: String,
    /// Conversa aberta. Vazia depois que a pessoa sai do Claude.
    session: String,
    folder: PathBuf,
    /// A conversa já tem mensagens. Sem elas, não há o que retomar.
    has_messages: bool,
    /// Início do turno atual.
    pub turn: Option<Duration>,
    /// Envio de uma mensagem que espera o fim do turno atual.
    queued: Option<Duration>,
    /// Desde quando espera a pessoa.
    pub waiting: Option<Duration>,
    /// Pedido de permissão que está na tela.
    asked: Option<u64>,
    /// Último turno de 10 segundos ou mais que não foi interrompido.
    last: Option<Finished>,
    /// Última leitura do contexto e o Claude que a fez. Pode chegar antes do
    /// `SessionStart` dele: quem lê passa por `context`.
    context: Option<(Process, Context)>,
}

/// O instante de início distingue o processo de outro que receba o mesmo número.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Process {
    id: u32,
    start: u64,
}

impl Process {
    /// `None` se o processo já terminou.
    fn of(id: u32) -> Option<Self> {
        let stat = fs::read_to_string(format!("/proc/{id}/stat")).ok()?;
        // O nome do processo pode ter espaços e parênteses.
        let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
        let is_zombie = fields.next()? == "Z";
        let start = fields.nth(18)?.parse().ok()?;
        (!is_zombie).then_some(Self { id, start })
    }

    fn is_alive(self) -> bool {
        Self::of(self.id) == Some(self)
    }
}

/// O que interessa do JSON que o Claude passa a cada hook.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Event {
    hook_event_name: String,
    session_id: String,
    cwd: PathBuf,
    source: String,
    reason: String,
    notification_type: String,
    agent_id: Option<String>,
    tool_name: String,
    tool_input: Value,
}

impl Event {
    /// O `PermissionRequest` não informa o identificador da ferramenta. O conteúdo não é
    /// gravado, porque pode ser grande e ter segredos.
    fn request(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        (&self.agent_id, &self.tool_name).hash(&mut hasher);
        self.tool_input.to_string().hash(&mut hasher);
        hasher.finish()
    }
}

impl Agent {
    /// O Claude aberto agora no terminal, cujo shell está em `status`. Com o shell parado,
    /// o Claude saiu, foi morto ou está suspenso.
    pub fn read(dir: &Path, id: &str, status: Option<&Status>) -> Option<Self> {
        status?.running.as_ref()?;
        let agent = load(dir, id)?;
        let is_open = !agent.session.is_empty() && agent.process?.is_alive();
        is_open.then_some(agent)
    }

    /// Só o turno conta: um agente parado não está processando.
    pub fn is_busy(&self) -> bool {
        self.turn.is_some() || self.waiting.is_some()
    }

    /// Contexto da conversa aberta.
    pub fn context(&self) -> Option<&Context> {
        let (process, context) = self.context.as_ref()?;
        let is_current = self.process == Some(*process) && self.session == context.session;
        is_current.then_some(context)
    }

    fn observe(&mut self, new: Context, process: Process) {
        // Ao trocar de conversa, o `SessionStart` vem antes: esta é da anterior.
        if self.process == Some(process) && self.session != new.session {
            return;
        }
        let old = self
            .context
            .take()
            .filter(|(owner, old)| *owner == process && old.session == new.session);
        let new = match old {
            Some((_, old)) => new.after(&old),
            None => new,
        };
        self.context = Some((process, new));
    }

    fn apply(&mut self, event: &Event, process: Process, command: &str, now: Duration) {
        let name = event.hook_event_name.as_str();
        if self.process != Some(process) {
            // Um Claude suspenso volta a valer quando recebe uma mensagem.
            if !["SessionStart", "UserPromptSubmit"].contains(&name) {
                return;
            }
            *self = Self {
                process: Some(process),
                last: self.last.take(),
                context: self.context.take(),
                folder: event.cwd.clone(),
                ..Self::default()
            };
        }
        self.command = command.into();
        self.session.clone_from(&event.session_id);
        match name {
            "SessionStart" => {
                self.folder.clone_from(&event.cwd);
                // Compactar acontece no meio de um turno.
                if event.source != "compact" {
                    self.has_messages = event.source == "resume";
                    self.end_turn();
                } else if let Some((_, context)) = &mut self.context {
                    context.compact();
                }
            }
            // Um sinal também encerra a sessão. No desligamento da máquina, a conversa
            // precisa continuar aqui para ser retomada.
            "SessionEnd" if !["clear", "resume", "other"].contains(&event.reason.as_str()) => {
                self.session.clear();
            }
            "UserPromptSubmit" => {
                self.has_messages = true;
                if self.turn.is_some() {
                    self.queued = Some(now);
                } else {
                    self.turn = Some(now);
                }
            }
            "Stop" => self.finish(0, now),
            "StopFailure" => self.finish(1, now),
            "Interrupt" => {
                let queued = self.queued;
                self.end_turn();
                self.turn = queued;
            }
            "PermissionRequest" => {
                self.waiting = Some(now);
                let is_question = QUESTIONS.contains(&event.tool_name.as_str());
                self.asked = (!is_question).then(|| event.request());
            }
            // Corrige um turno que terminou sem nenhum outro aviso.
            "Notification" if event.notification_type == "idle_prompt" => self.end_turn(),
            "Notification" => {
                self.waiting = self.waiting.or(Some(now));
                self.asked = None;
            }
            // Outra ferramenta pode terminar enquanto o pedido desta continua na tela.
            "PostToolUse" | "PostToolUseFailure" if self.asked == Some(event.request()) => {
                self.waiting = None;
            }
            // As mensagens da fila entram no turno depois de cada lote de ferramentas.
            "PostToolBatch" if event.agent_id.is_none() => {
                self.waiting = None;
                self.queued = None;
            }
            _ => {}
        }
        if self.waiting.is_none() {
            self.asked = None;
        }
        if self.context().is_none() {
            self.context = None;
        }
    }

    fn end_turn(&mut self) {
        self.turn = None;
        self.queued = None;
        self.waiting = None;
    }

    fn finish(&mut self, code: i32, now: Duration) {
        let finished = self.turn.map(|start| Finished {
            start,
            end: now,
            code,
            command: NAME.into(),
        });
        if let Some(turn) = finished.filter(|turn| turn.duration() >= LONG_TASK) {
            self.last = Some(turn);
        }
        let queued = self.queued;
        self.end_turn();
        self.turn = queued;
    }
}

/// Último turno longo, mesmo que o Claude já tenha saído. `None` se não deu para ler.
pub fn last_long(dir: &Path, id: &str) -> Option<Option<Finished>> {
    Some(load(dir, id)?.last)
}

pub fn path(dir: &Path, id: &str) -> PathBuf {
    dir.join(DIR).join(id)
}

fn load(dir: &Path, id: &str) -> Option<Agent> {
    let mut file = File::open(path(dir, id)).ok()?;
    file.lock_shared().ok()?;
    parse(&mut file)
}

/// Um arquivo recém-criado está vazio.
fn parse(file: &mut File) -> Option<Agent> {
    let mut content = Vec::new();
    file.read_to_end(&mut content).ok()?;
    if content.is_empty() {
        return Some(Agent::default());
    }
    serde_json::from_slice(&content).ok()
}

/// Altera o arquivo no lugar e com trava: hooks simultâneos não se perdem, e um hook
/// atrasado não recria o arquivo de um terminal fechado.
fn update(dir: &Path, id: &str, change: impl FnOnce(&mut Agent)) -> io::Result<()> {
    let mut file = File::options().read(true).write(true).open(path(dir, id))?;
    file.lock()?;
    let old = parse(&mut file);
    let mut agent = old.clone().unwrap_or_default();
    change(&mut agent);
    if old.as_ref() == Some(&agent) {
        return Ok(());
    }
    let content = serde_json::to_vec(&agent)?;
    file.rewind()?;
    file.write_all(&content)?;
    file.set_len(content.len() as u64)
}

/// Executado a cada hook, com o JSON do Claude na entrada. Uma falha não pode atrapalhar
/// o Claude, então é ignorada.
pub fn record() {
    let mut input = Vec::new();
    let _ = io::stdin().read_to_end(&mut input);
    let is_print = env::var("CLAUDE_CODE_ENTRYPOINT").is_ok_and(|entry| entry.starts_with("sdk"));
    let (Some(process), Some((dir, id)), false) = (caller(), terminal(), is_print) else {
        return;
    };
    if let Ok(event) = serde_json::from_slice(&input) {
        let command = status::running_since(&dir, &id).unwrap_or_default();
        let _ = update(&dir, &id, |agent| {
            agent.apply(&event, process, &command, now());
        });
    }
}

/// Grava o contexto que o Claude informou à statusline. Uma falha é ignorada.
pub fn record_context(status: &Value) {
    if let (Some(process), Some((dir, id)), Some(context)) =
        (caller(), terminal(), Context::parse(status))
    {
        let _ = update(&dir, &id, |agent| agent.observe(context, process));
    }
}

/// O Claude que executou este processo.
fn caller() -> Option<Process> {
    Process::of(env::var(PROCESS).ok()?.parse().ok()?)
}

/// Pasta de dados e terminal em que este processo roda.
pub fn terminal() -> Option<(PathBuf, String)> {
    let id = env::var(TERMINAL).ok().filter(|id| is_uuid(id))?;
    Some((env::var_os(DATA)?.into(), id))
}

/// A pessoa respondeu ao pedido de permissão feito em `since`. Nenhum hook avisa isso, e
/// o próximo só vem quando a ferramenta termina. Um pedido mais novo continua esperando.
pub fn answer(dir: &Path, id: &str, since: Duration) -> io::Result<()> {
    update(dir, id, |agent| {
        if agent.asked.is_some() && agent.waiting == Some(since) {
            agent.asked = None;
            agent.waiting = None;
        }
    })
}

/// Chamada antes de restaurar um terminal. Guarda a conversa que estava aberta quando o
/// shell morreu e, se ela não puder ser retomada, devolve o motivo.
pub fn suspend(dir: &Path, id: &str) -> io::Result<Option<&'static str>> {
    let Some(agent) = load(dir, id) else {
        // Sem a integração do shell, não há arquivo.
        let reason = "o registro dela está ilegível";
        return Ok(path(dir, id).exists().then_some(reason));
    };
    update(dir, id, |agent| {
        *agent = Agent {
            last: agent.last.take(),
            ..Agent::default()
        };
    })?;
    // De volta ao shell, a conversa já não estava aberta.
    let was_open = status::running_since(dir, id).is_some_and(|start| start == agent.command);
    if !was_open || !agent.has_messages || agent.session.is_empty() {
        return Ok(None);
    }
    if !is_uuid(&agent.session) {
        return Ok(Some("o identificador salvo é inválido"));
    }
    // O Claude procura as conversas pela pasta em que foi aberto.
    let folder = agent.folder.as_os_str().as_encoded_bytes();
    session::write_private(&dir.join(restore::FOLDERS).join(id), folder)?;
    session::write_private(&dir.join(RESUME).join(id), agent.session.as_bytes())?;
    Ok(None)
}

/// Conversa a retomar neste terminal. Só é devolvida uma vez.
pub fn take_resume(dir: &Path, id: &str) -> Option<String> {
    let path = dir.join(RESUME).join(id);
    let session = fs::read_to_string(&path).ok()?;
    fs::remove_file(path).ok()?;
    is_uuid(&session).then_some(session)
}

fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.char_indices().all(|(index, char)| match index {
            8 | 13 | 18 | 23 => char == '-',
            _ => char.is_ascii_hexdigit(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use std::thread;

    const CONVERSATION: &str = "0b7f0c0e-1111-4222-8333-444455556666";
    const PROCESS: Process = Process { id: 1, start: 1 };

    fn seconds(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    /// Aplica eventos de um mesmo Claude: instante, nome e os outros campos.
    fn apply(agent: &mut Agent, events: &[(u64, &str, Value)]) {
        for (time, name, fields) in events {
            let mut fields = fields.clone();
            fields["hook_event_name"] = (*name).into();
            fields["session_id"] = CONVERSATION.into();
            let event = serde_json::from_value(fields).unwrap();
            agent.apply(&event, PROCESS, "1.00", seconds(*time));
        }
    }

    fn started() -> Agent {
        let mut agent = Agent::default();
        let start = json!({"source": "startup", "cwd": "/tmp"});
        apply(&mut agent, &[(1, "SessionStart", start)]);
        agent
    }

    fn bash(command: &str) -> Value {
        json!({"tool_name": "Bash", "tool_input": {"command": command}})
    }

    #[test]
    fn conta_o_tempo_por_turno() {
        let mut agent = started();
        assert_eq!((agent.turn, agent.has_messages), (None, false));
        apply(&mut agent, &[(5, "UserPromptSubmit", json!({}))]);
        assert_eq!(agent.turn, Some(seconds(5)));
        apply(&mut agent, &[(14, "Stop", json!({}))]);
        assert_eq!((agent.turn, &agent.last), (None, &None), "9 segundos");

        let turn = |end| [(20, "UserPromptSubmit", json!({})), (40, end, json!({}))];
        apply(&mut agent, &turn("Interrupt"));
        assert_eq!((agent.turn, &agent.last), (None, &None), "interrompido");
        apply(&mut agent, &turn("StopFailure"));
        let last = agent.last.clone().unwrap();
        assert_eq!(
            (last.start, last.end, last.code),
            (seconds(20), seconds(40), 1)
        );
        // Um turno curto não apaga o último longo.
        apply(
            &mut agent,
            &[
                (50, "UserPromptSubmit", json!({})),
                (51, "SessionStart", json!({"source": "compact"})),
            ],
        );
        assert_eq!(agent.turn, Some(seconds(50)));
        apply(&mut agent, &[(52, "Stop", json!({}))]);
        assert_eq!(agent.last, Some(last));
    }

    #[test]
    fn mensagem_na_fila_abre_o_turno_seguinte() {
        let queued = [
            (5, "UserPromptSubmit", json!({})),
            (7, "UserPromptSubmit", json!({})),
        ];
        for end in ["Stop", "Interrupt"] {
            let mut agent = started();
            apply(&mut agent, &queued);
            apply(&mut agent, &[(9, end, json!({}))]);
            assert_eq!(agent.turn, Some(seconds(7)), "{end}");
            apply(&mut agent, &[(10, "Stop", json!({}))]);
            assert_eq!(agent.turn, None);
        }
        // Depois de um lote de ferramentas, ela já entrou neste turno.
        let mut agent = started();
        apply(&mut agent, &queued);
        let end = [(8, "PostToolBatch", json!({})), (9, "Stop", json!({}))];
        apply(&mut agent, &end);
        assert_eq!(agent.turn, None);
    }

    #[test]
    fn espera_ate_a_resposta_ao_pedido() {
        let mut agent = started();
        let ask = [
            (5, "UserPromptSubmit", json!({})),
            (6, "PermissionRequest", bash("make")),
        ];
        apply(&mut agent, &ask);
        assert_eq!(agent.waiting, Some(seconds(6)));
        // Outra ferramenta, em paralelo, e a de um subagente.
        apply(&mut agent, &[(7, "PostToolUse", bash("ls"))]);
        let mut other = bash("make");
        other["agent_id"] = "x".into();
        let batch = json!({"agent_id": "x"});
        apply(
            &mut agent,
            &[(7, "PostToolUse", other), (7, "PostToolBatch", batch)],
        );
        assert_eq!(agent.waiting, Some(seconds(6)));
        for end in ["PostToolUse", "PostToolUseFailure", "PostToolBatch"] {
            let mut agent = agent.clone();
            apply(&mut agent, &[(8, end, bash("make"))]);
            assert_eq!(
                (agent.waiting, agent.turn),
                (None, Some(seconds(5))),
                "{end}"
            );
        }
        apply(&mut agent, &[(9, "Interrupt", json!({}))]);
        assert_eq!((agent.waiting, agent.turn), (None, None));

        let dialog = json!({"notification_type": "elicitation_dialog"});
        apply(&mut agent, &[(10, "Notification", dialog)]);
        assert!(agent.is_busy() && agent.waiting.is_some());
        let idle = json!({"notification_type": "idle_prompt"});
        apply(&mut agent, &[(90, "Notification", idle)]);
        assert!(!agent.is_busy());
    }

    #[test]
    fn sair_fecha_a_conversa_mas_um_sinal_nao() {
        let mut agent = started();
        for reason in ["other", "clear", "resume"] {
            apply(&mut agent, &[(5, "SessionEnd", json!({"reason": reason}))]);
            assert_eq!(agent.session, CONVERSATION);
        }
        let exit = json!({"reason": "prompt_input_exit"});
        apply(&mut agent, &[(5, "SessionEnd", exit)]);
        assert_eq!(agent.session, "");
    }

    #[test]
    fn o_contexto_e_o_da_conversa_aberta() {
        let context = |session: &str, tokens: u64| {
            Context::parse(&json!({
                "session_id": session,
                "workspace": {"current_dir": "/tmp"},
                "context_window": {"total_input_tokens": tokens, "used_percentage": 90},
            }))
            .unwrap()
        };
        let tokens = |agent: &Agent| Some(agent.context()?.reading?.tokens);
        let open = |agent: &mut Agent, session: &str, process, source: &str| {
            let event = Event {
                hook_event_name: "SessionStart".into(),
                session_id: session.into(),
                source: source.into(),
                ..Event::default()
            };
            agent.apply(&event, process, "1.00", seconds(1));
        };

        // Ao retomar, a leitura pode chegar antes do evento.
        let mut agent = Agent::default();
        agent.observe(context("a", 10), PROCESS);
        assert_eq!(tokens(&agent), None);
        open(&mut agent, "a", PROCESS, "resume");
        assert_eq!(tokens(&agent), Some(10));
        // Compactar só descarta a leitura anterior.
        open(&mut agent, "a", PROCESS, "compact");
        agent.observe(context("a", 10), PROCESS);
        assert_eq!(tokens(&agent), None);
        assert!(agent.context().is_some());
        agent.observe(context("a", 7), PROCESS);
        assert_eq!(tokens(&agent), Some(7));
        // Limpar troca a conversa, e a statusline da anterior não vale mais.
        open(&mut agent, "b", PROCESS, "clear");
        agent.observe(context("a", 8), PROCESS);
        assert_eq!(agent.context(), None);
        agent.observe(context("b", 9), PROCESS);
        assert_eq!(tokens(&agent), Some(9));
        // A mesma conversa em outro processo começa sem leitura.
        let other = Process { id: 2, start: 2 };
        open(&mut agent, "b", other, "resume");
        assert_eq!(agent.context(), None);
        agent.observe(context("b", 11), PROCESS);
        assert_eq!(agent.context(), None);
    }

    #[test]
    fn eventos_de_outro_processo_nao_se_misturam() {
        let mut agent = started();
        let other = Process { id: 2, start: 2 };
        let mut send = |name: &str| {
            let event = Event {
                hook_event_name: name.into(),
                session_id: "outra".into(),
                ..Event::default()
            };
            agent.apply(&event, other, "2.00", seconds(9));
            (agent.session.clone(), agent.turn)
        };
        assert_eq!(send("PermissionRequest"), (CONVERSATION.into(), None));
        assert_eq!(send("UserPromptSubmit"), ("outra".into(), Some(seconds(9))));
    }

    /// Pasta de dados com o terminal `a`.
    struct Data(PathBuf);

    impl Data {
        fn new(name: &str) -> Self {
            let name = format!("surubash-agent-{name}-{}", std::process::id());
            let dir = env::temp_dir().join(name);
            session::install_assets(&dir).unwrap();
            let file = path(&dir, "a");
            session::private_file().append(true).open(file).unwrap();
            Self(dir)
        }

        fn status(&self, start: &str) {
            let line = format!("7\x1f{start}\x1fclaude\x1f\x1f\x1f\x1f\n");
            fs::write(status::path(&self.0, "a"), line).unwrap();
        }

        fn write(&self, agent: &Agent) {
            update(&self.0, "a", |saved| *saved = agent.clone()).unwrap();
        }
    }

    impl Drop for Data {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn so_vale_com_o_processo_vivo_e_o_shell_ocupado() {
        let data = Data::new("vivo");
        let dir = &data.0;
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
        let mut agent = started();
        agent.process = Process::of(child.id());
        data.write(&agent);
        let busy = Status {
            running: Some(status::Running {
                start: seconds(1),
                command: "claude".into(),
            }),
            last: None,
        };
        assert_eq!(Agent::read(dir, "a", Some(&busy)), Some(agent));
        assert_eq!(Agent::read(dir, "a", Some(&Status::default())), None);
        assert_eq!(Agent::read(dir, "a", None), None);
        child.kill().unwrap();
        // Ainda sem `wait`, o processo existe, mas já morreu.
        while Process::of(child.id()).is_some() {
            thread::yield_now();
        }
        assert_eq!(Agent::read(dir, "a", Some(&busy)), None);
        child.wait().unwrap();
    }

    #[test]
    fn gravacoes_simultaneas_nao_se_perdem() {
        let data = Data::new("trava");
        let dir = &data.0;
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let dir = dir.clone();
                thread::spawn(move || {
                    for _ in 0..50 {
                        let add = |agent: &mut Agent| agent.command.push('x');
                        update(&dir, "a", add).unwrap();
                        assert!(load(&dir, "a").is_some());
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(load(dir, "a").unwrap().command.len(), 400);
        // Encurtar não deixa sobras.
        data.write(&Agent::default());
        assert_eq!(load(dir, "a"), Some(Agent::default()));
        let mode = fs::metadata(path(dir, "a")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        session::forget(dir, "a");
        assert!(update(dir, "a", |_| {}).is_err());
        assert!(!path(dir, "a").exists());
    }

    #[test]
    fn a_resposta_pelo_teclado_so_vale_para_permissoes() {
        let data = Data::new("tecla");
        let waiting = |tool: &str, since: u64| {
            let mut agent = started();
            let event = json!({"tool_name": tool});
            apply(&mut agent, &[(6, "PermissionRequest", event)]);
            data.write(&agent);
            answer(&data.0, "a", seconds(since)).unwrap();
            load(&data.0, "a").unwrap().waiting
        };
        assert_eq!(waiting("Bash", 6), None);
        assert_eq!(waiting("Bash", 5), Some(seconds(6)), "pedido anterior");
        assert_eq!(waiting("AskUserQuestion", 6), Some(seconds(6)));
    }

    #[test]
    fn so_retoma_a_conversa_que_estava_aberta() {
        let data = Data::new("retomar");
        let dir = &data.0;
        let mut open = started();
        apply(&mut open, &[(5, "UserPromptSubmit", json!({}))]);
        open.last = Some(Finished {
            start: seconds(1),
            end: seconds(20),
            code: 0,
            command: NAME.into(),
        });
        let suspend = |agent: &Agent, start: &str| {
            data.write(agent);
            data.status(start);
            let reason = suspend(dir, "a").unwrap();
            assert_eq!(last_long(dir, "a"), Some(agent.last.clone()));
            (reason, take_resume(dir, "a"))
        };
        assert_eq!(suspend(&open, "1.00"), (None, Some(CONVERSATION.into())));
        assert_eq!(take_resume(dir, "a"), None, "só uma vez");
        assert_eq!(fs::read(dir.join("folder/a")).unwrap(), b"/tmp");
        assert_eq!(suspend(&open, ""), (None, None), "shell parado");
        assert_eq!(suspend(&open, "9.00"), (None, None), "outro comando");

        let mut other = open.clone();
        other.session.clear();
        assert_eq!(suspend(&other, "1.00"), (None, None), "conversa encerrada");
        other.session = "$(touch x)".into();
        let (reason, resumed) = suspend(&other, "1.00");
        assert!(reason.is_some() && resumed.is_none());
        assert_eq!(suspend(&started(), "1.00"), (None, None), "sem mensagens");

        fs::write(path(dir, "a"), "{").unwrap();
        assert!(super::suspend(dir, "a").unwrap().is_some());
    }
}
