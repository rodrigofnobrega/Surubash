use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{env, thread};

use crate::agent;
use crate::alert;
use crate::launcher;
use crate::restore;
use crate::status::{self, Status};

pub const SOCKET: &str = "surubash";
const SAVE_INTERVAL: Duration = Duration::from_secs(10);

pub fn data_dir() -> PathBuf {
    let base = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home().join(".local/share"));
    base.join("surubash")
}

/// Caminho do executável. Depois de uma atualização com o programa aberto, o Linux
/// acrescenta ` (deleted)` ao nome, e o arquivo novo está no caminho sem isso.
pub fn program() -> io::Result<PathBuf> {
    env::current_exe().map(without_deleted)
}

fn without_deleted(path: PathBuf) -> PathBuf {
    match path.as_os_str().as_bytes().strip_suffix(b" (deleted)") {
        Some(name) if !path.exists() => OsString::from_vec(name.to_vec()).into(),
        _ => path,
    }
}

pub fn home() -> PathBuf {
    env::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

pub fn install_assets(dir: &Path) -> io::Result<()> {
    let subs = ["shell", "history", status::DIR, restore::FOLDERS];
    for sub in subs
        .into_iter()
        .chain([restore::DIR, restore::ENDED, alert::DIR])
        .chain([agent::DIR, agent::RESUME, launcher::DIR])
    {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir.join(sub))?;
    }
    let assets: [(&str, &[u8]); 5] = [
        ("tmux.conf", include_bytes!("../assets/tmux.conf")),
        ("shell/.zshenv", include_bytes!("../assets/shell/.zshenv")),
        ("shell/bashrc", include_bytes!("../assets/shell/bashrc")),
        (
            "shell/integration.sh",
            include_bytes!("../assets/shell/integration.sh"),
        ),
        (
            "shell/restore.sh",
            include_bytes!("../assets/shell/restore.sh"),
        ),
    ];
    for (name, content) in assets {
        write_private(&dir.join(name), content)?;
    }
    Ok(())
}

/// Terminais vivos, do mais antigo para o mais novo.
pub fn list(socket: &str) -> io::Result<Vec<String>> {
    let sessions = tmux(
        socket,
        &["list-sessions", "-F", "#{session_id} #{session_name}"],
    )?
    .unwrap_or_default();
    let mut sessions: Vec<(u32, String)> = String::from_utf8_lossy(&sessions)
        .lines()
        .filter_map(|line| {
            let (order, id) = line.strip_prefix('$')?.split_once(' ')?;
            Some((order.parse().ok()?, id.to_owned()))
        })
        .collect();
    sessions.sort();
    Ok(sessions.into_iter().map(|(_, id)| id).collect())
}

/// Abre a sessão, criando o servidor se preciso. O escopo do systemd separa o
/// servidor do processo da janela, que o KDE encerra junto com o aplicativo.
pub fn attach_command(socket: &str, dir: &Path, id: &str) -> io::Result<Vec<String>> {
    let shell = env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let integration = integration(dir, id, &shell)?;
    let mut command = shell_command(&free_scope(dir, id), &shell);
    command.extend(integration.args);
    if restore::is_prepared(dir, id) {
        command = restore::command(dir, id, command);
    }
    let dir = dir.display();
    let mut argv = scope_command(&[]);
    argv.extend(["env", "-u", "TMUX", "-u", "VTE_VERSION"].map(String::from));
    argv.push(format!("SURUBASH_BIN={}", program()?.display()));
    argv.push(format!("SURUBASH_DATA={dir}"));
    argv.extend(["tmux", "-L", socket, "-f"].map(String::from));
    argv.push(format!("{dir}/tmux.conf"));
    argv.extend(["new-session", "-A", "-s", id].map(String::from));

    argv.extend(["-e".into(), format!("SURUBASH_TERMINAL={id}")]);
    for var in integration.vars {
        argv.extend(["-e".into(), var]);
    }
    argv.extend(command);
    Ok(argv)
}

#[derive(Default)]
struct Integration {
    vars: Vec<String>,
    args: Vec<String>,
}

/// O que faz o shell carregar `assets/shell`. Outros shells abrem sem nada disso.
fn integration(dir: &Path, id: &str, shell: &str) -> io::Result<Integration> {
    let mut integration = Integration::default();
    let files = dir.join("shell");
    match shell.rsplit('/').next() {
        Some("zsh") => integration.vars.extend([
            format!("ZDOTDIR={}", files.display()),
            format!(
                "SURUBASH_ZDOTDIR={}",
                env::var("ZDOTDIR").unwrap_or_default()
            ),
        ]),
        Some("bash") => integration.args.extend([
            "--rcfile".into(),
            files.join("bashrc").display().to_string(),
        ]),
        _ => return Ok(integration),
    }
    // Criado aqui, e não pelo shell, para ter a permissão certa com qualquer `umask`.
    let status = status::path(dir, id);
    private_file().append(true).open(&status)?;
    let var = format!("{}={}", status::VARIABLE, status.display());
    integration.vars.push(var);
    private_file().append(true).open(agent::path(dir, id))?;
    // O servidor tmux pode ter sido iniciado por outra versão do programa.
    let program = program()?;
    let var = format!("SURUBASH_BIN={}", program.display());
    integration.vars.push(var);
    Ok(integration)
}

/// O escopo próprio de cada terminal reúne todos os processos dele, inclusive os
/// que saíram da árvore do shell, para que `close` alcance todos.
fn shell_command(scope: &str, shell: &str) -> Vec<String> {
    let mut argv = scope_command(&[
        &format!("--unit={scope}"),
        "--property=SendSIGHUP=yes",
        "--property=TimeoutStopSec=2",
    ]);
    // Sem estas variáveis os programas não percebem o tmux. Com elas, o Claude copia
    // para o buffer do tmux em vez da área de transferência.
    argv.extend(["env", "-u", "TMUX", "-u", "TMUX_PANE", shell].map(String::from));
    argv
}

fn scope_command(options: &[&str]) -> Vec<String> {
    let mut argv = vec!["systemd-run", "--user", "--scope", "--quiet", "--collect"];
    argv.extend(options);
    argv.push("--");
    argv.into_iter().map(String::from).collect()
}

fn scope(id: &str) -> String {
    format!("surubash-{id}.scope")
}

/// Se o servidor caiu, processos desvinculados do shell antigo podem manter o escopo
/// dele. O terminal restaurado usa outro nome, que `close` também alcança.
fn free_scope(dir: &Path, id: &str) -> String {
    let is_active = || {
        let args = ["--user", "--quiet", "is-active", &scope(id)];
        let status = Command::new("systemctl").args(args).status();
        status.is_ok_and(|status| status.success())
    };
    if !restore::is_prepared(dir, id) || !is_active() {
        return scope(id);
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    scope(&format!("{id}.{}", now.unwrap_or_default().as_millis()))
}

/// Pasta atual do programa em primeiro plano no terminal.
pub fn current_dir(socket: &str, id: &str) -> Option<PathBuf> {
    let target = format!("={id}:");
    let args = ["display", "-p", "-t", &target, "#{pane_current_path}"];
    let mut path = tmux(socket, &args).ok()??;
    path.pop_if(|byte| *byte == b'\n');
    Some(PathBuf::from(OsString::from_vec(path))).filter(|path| path.is_dir())
}

/// Diz se há um comando em execução. A integração do shell percebe laços só com
/// comandos internos. O `/proc` atende os shells sem ela: com um comando em primeiro
/// plano, o terminal pertence a um grupo de processos que não é o do shell.
// ponytail: não vê tarefas em segundo plano; o escopo do terminal as listaria.
pub fn is_busy(socket: &str, dir: &Path, id: &str) -> io::Result<bool> {
    if Status::read(dir, id).is_some_and(|status| status.running.is_some()) {
        return Ok(true);
    }
    let target = format!("={id}:");
    let Some(pid) = tmux(socket, &["display", "-p", "-t", &target, "#{pane_pid}"])? else {
        return Ok(false);
    };
    let pid = String::from_utf8_lossy(&pid).trim().to_owned();
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    Ok(has_foreground_command(&stat))
}

/// Recebe `/proc/<pid>/stat`. O nome do processo pode conter espaços e
/// parênteses, então os campos são contados a partir do último `)`.
fn has_foreground_command(stat: &str) -> bool {
    let fields: Vec<&str> = stat
        .rsplit(')')
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .collect();
    let (Some(group), Some(foreground)) = (fields.get(2), fields.get(5)) else {
        return false;
    };
    group != foreground
}

/// Digita uma linha no terminal, como se fosse a pessoa.
pub fn type_line(socket: &str, id: &str, line: &str) -> io::Result<()> {
    let target = format!("={id}:");
    tmux(socket, &["send-keys", "-t", &target, "-l", line])?;
    tmux(socket, &["send-keys", "-t", &target, "Enter"])?;
    Ok(())
}

/// Encerra o shell e todos os processos do terminal. O systemd envia SIGTERM e
/// SIGHUP e, após o prazo do escopo, SIGKILL, mesmo que a janela já tenha fechado.
pub fn close(socket: &str, id: &str) -> io::Result<()> {
    let scopes = [scope(id), scope(&format!("{id}.*"))];
    Command::new("systemctl")
        .args(["--user", "--quiet", "--no-block", "stop"])
        .args(scopes)
        .output()?;
    tmux(socket, &["kill-session", "-t", &format!("={id}")])?;
    Ok(())
}

/// Apaga tudo o que foi salvo de um terminal que não volta mais.
pub fn forget(dir: &Path, id: &str) {
    let _lock = lock_saves(dir);
    for file in restore::files(dir, id) {
        let _ = fs::remove_file(file);
    }
}

/// Copia histórico e pasta para o disco até o servidor tmux, de processo `server`,
/// terminar. Um servidor novo tem o próprio salvamento, e dois disputariam os arquivos.
pub fn save_loop(dir: &Path, server: &str) -> io::Result<()> {
    let process = Path::new("/proc").join(server);
    while process.exists() && save_histories(dir, SOCKET)? {
        thread::sleep(SAVE_INTERVAL);
    }
    Ok(())
}

/// A sessão termina antes de os arquivos serem apagados. Com a trava, um salvamento já
/// começado acaba antes disso, e um novo não encontra mais a sessão.
fn lock_saves(dir: &Path) -> io::Result<File> {
    let lock = File::open(dir.join("history"))?;
    lock.lock()?;
    Ok(lock)
}

fn save_histories(dir: &Path, socket: &str) -> io::Result<bool> {
    let format = "#{pane_id} #{alternate_on} #{history_size} #{session_name}";
    let Some(panes) = tmux(socket, &["list-panes", "-a", "-F", format])? else {
        return Ok(false);
    };
    for pane in String::from_utf8_lossy(&panes).lines() {
        let fields: Vec<&str> = pane.splitn(4, ' ').collect();
        let [pane, alternate, history, id] = fields[..] else {
            continue;
        };
        if restore::is_running(dir, id) {
            continue;
        }
        // Uma falha, como a de disco cheio, não pode parar o salvamento de vez.
        if let Err(error) = save_terminal(dir, socket, id, pane, (alternate, history)) {
            eprintln!("Não foi possível salvar o terminal {id}: {error}");
        }
    }
    Ok(true)
}

fn save_terminal(
    dir: &Path,
    socket: &str,
    id: &str,
    pane: &str,
    (alternate, history): (&str, &str),
) -> io::Result<()> {
    let _lock = lock_saves(dir)?;
    let capture = |options: &[&str]| {
        let args = [&["capture-pane", "-peJ", "-t", pane], options].concat();
        tmux(socket, &args)
    };
    // Com um programa em tela alternativa, `-a` traz a tela normal que ele cobriu, mas
    // não o que já rolou para fora dela.
    let text = match (alternate, history) {
        ("1", "0") => capture(&["-a"])?,
        ("1", _) => capture(&["-S", "-", "-E", "-1"])?
            .zip(capture(&["-a"])?)
            .map(|(above, screen)| [above, screen].concat()),
        _ => capture(&["-S", "-"])?,
    };
    // `None` aqui é um terminal que fechou depois da listagem.
    let Some(text) = text else {
        return Ok(());
    };
    write_changed(&dir.join("history").join(id), restore::tail(&text))?;
    if let Some(folder) = current_dir(socket, id) {
        let path = dir.join(restore::FOLDERS).join(id);
        write_changed(&path, folder.as_os_str().as_bytes())?;
    }
    Ok(())
}

fn write_changed(path: &Path, content: &[u8]) -> io::Result<()> {
    if fs::read(path).is_ok_and(|saved| saved == content) {
        return Ok(());
    }
    write_private(path, content)
}

fn tmux(socket: &str, args: &[&str]) -> io::Result<Option<Vec<u8>>> {
    let output = Command::new("tmux")
        .args(["-L", socket])
        .args(args)
        .output()?;
    Ok(output.status.success().then_some(output.stdout))
}

pub fn private_file() -> OpenOptions {
    let mut options = File::options();
    options.create(true).mode(0o600);
    options
}

/// Grava em um arquivo temporário e renomeia, para uma queda no meio da
/// gravação não corromper a versão anterior.
pub fn write_private(path: &Path, content: &[u8]) -> io::Result<()> {
    let temporary = path.with_added_extension("tmp");
    let mut file = private_file().write(true).truncate(true).open(&temporary)?;
    file.write_all(content)?;
    file.sync_all()?;
    fs::rename(temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    #[test]
    fn caminho_do_programa_vale_depois_de_uma_atualizacao() {
        let clean = |path: &str| without_deleted(path.into());
        assert_eq!(clean("/x/surubash (deleted)"), Path::new("/x/surubash"));
        assert_eq!(clean("/x/surubash"), Path::new("/x/surubash"));
    }

    struct Server {
        dir: PathBuf,
        socket: String,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = tmux(&self.socket, &["kill-server"]);
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn wait_for(path: &Path, expected: &str) -> String {
        let limit = Instant::now() + Duration::from_secs(10);
        loop {
            let text = fs::read_to_string(path).unwrap_or_default();
            if text.contains(expected) {
                return text;
            }
            assert!(Instant::now() < limit, "sem {expected:?} em {text:?}");
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn grava_historico_e_fim_do_comando_sem_janela() {
        let id = std::process::id();
        let server = Server {
            dir: env::temp_dir().join(format!("surubash-test-{id}")),
            socket: format!("surubash-test-{id}"),
        };
        let dir = &server.dir;
        install_assets(dir).unwrap();
        let status_file = status::path(dir, "a");
        private_file().append(true).open(&status_file).unwrap();
        let status = Command::new("tmux")
            .args(["-L", &server.socket, "-f"])
            .arg(dir.join("tmux.conf"))
            .args(["new-session", "-d", "-s", "a", "-e", "SURUBASH_TERMINAL=a"])
            .args(["-e", &format!("SURUBASH_STATUS={}", status_file.display())])
            .args(["-e", &format!("ZDOTDIR={}/shell", dir.display())])
            // Pasta vazia no lugar da configuração pessoal de quem roda o teste.
            .args(["-e", &format!("SURUBASH_ZDOTDIR={}", dir.display())])
            .args(["env", "zsh"])
            // Falha de propósito: o salvador morto não pode atrapalhar o terminal.
            .env("SURUBASH_BIN", "false")
            .env_remove("TMUX")
            .status()
            .unwrap();
        assert!(status.success());

        let keys = ["send-keys", "-t", "a", "echo marca; (exit 3)", "Enter"];
        tmux(&server.socket, &keys).unwrap().unwrap();
        let line = wait_for(&status_file, "\x1f3\x1fecho marca; (exit 3)\n");
        let start = line.split('\x1f').nth(3).unwrap();
        assert!(start.parse::<f64>().unwrap() > 0.0);

        assert!(save_histories(dir, &server.socket).unwrap());
        let history = dir.join("history/a");
        assert!(fs::read_to_string(&history).unwrap().contains("\nmarca"));
        for file in [&history, &status_file] {
            let mode = fs::metadata(file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    /// Abre `shell`, sem a configuração pessoal, no escopo próprio do terminal.
    fn open_shell(server: &Server, id: &str, shell: &str) {
        fs::create_dir_all(&server.dir).unwrap();
        // Sem este arquivo, o zsh abre o assistente de primeira execução.
        fs::write(server.dir.join(".zshrc"), "").unwrap();
        let status = Command::new("tmux")
            .args(["-L", &server.socket, "-f", "/dev/null"])
            .args(["new-session", "-d", "-s", id])
            .args(["-e", &format!("HOME={}", server.dir.display())])
            .args(["-e", &format!("ZDOTDIR={}", server.dir.display())])
            .args(shell_command(&scope(id), shell))
            .env_remove("TMUX")
            .status()
            .unwrap();
        assert!(status.success());
    }

    fn wait_until(what: &str, condition: impl Fn() -> bool) {
        let limit = Instant::now() + Duration::from_secs(10);
        while !condition() {
            assert!(Instant::now() < limit, "tempo esgotado: {what}");
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn percebe_comando_e_encerra_todos_os_processos() {
        let pid = std::process::id();
        let server = Server {
            dir: env::temp_dir().join(format!("surubash-test-close-{pid}")),
            socket: format!("surubash-test-close-{pid}"),
        };
        let socket = &server.socket;
        let ids = ["zsh", "bash"].map(|shell| (format!("test-{pid}-{shell}"), shell));
        for (id, shell) in &ids {
            open_shell(&server, id, shell);
        }
        // Ordem de abertura, que aqui é o contrário da alfabética.
        assert_eq!(list(socket).unwrap(), ids.clone().map(|(id, _)| id));

        let folder = fs::canonicalize(&server.dir).unwrap().join("com espaço");
        fs::create_dir(&folder).unwrap();
        let (id, _) = &ids[0];
        let line = format!("cd '{}'", folder.display());
        tmux(socket, &["send-keys", "-t", id, &line, "Enter"]).unwrap();
        wait_until("pasta atual", || {
            current_dir(socket, id).as_ref() == Some(&folder)
        });
        assert_eq!(current_dir(socket, "inexistente"), None);

        let script = server.dir.join("surdo.sh");
        let ignore_signals =
            "trap '' HUP TERM INT; echo $$ >> $1; for _ in $(seq 60); do sleep 1; done";
        fs::write(&script, ignore_signals).unwrap();
        let script = script.display();

        for (id, shell) in &ids {
            let children = server.dir.join(shell);
            let file = children.display();
            // O primeiro sai da árvore e da sessão do shell; o segundo fica na frente.
            let line = format!("(setsid sh {script} {file} &); sh {script} {file}");
            assert!(!is_busy(socket, &server.dir, id).unwrap(), "{shell} parado");
            tmux(socket, &["send-keys", "-t", id, &line, "Enter"]).unwrap();
            let pids = || fs::read_to_string(&children).unwrap_or_default();
            wait_until("processos iniciados", || pids().lines().count() == 2);
            assert!(
                is_busy(socket, &server.dir, id).unwrap(),
                "{shell} com comando"
            );

            close(socket, id).unwrap();
            let alive = |pid: &str| Path::new("/proc").join(pid).exists();
            wait_until("processos encerrados", || !pids().lines().any(alive));
        }
        assert!(list(socket).unwrap().is_empty());
    }

    /// Terminal com a integração do shell e uma pasta pessoal própria.
    struct Integrated {
        server: Server,
        id: String,
    }

    impl Integrated {
        /// `files` são os arquivos de configuração da pasta pessoal.
        fn open(name: &str, shell: &[&str], files: &[(&str, &str)]) -> Self {
            let id = format!("test-{}-{name}", std::process::id());
            let server = Server {
                dir: env::temp_dir().join(format!("surubash-{id}")),
                socket: format!("surubash-{id}"),
            };
            let dir = &server.dir;
            install_assets(dir).unwrap();
            for (name, content) in files {
                let path = dir.join(name);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, content).unwrap();
            }
            let integration = integration(dir, &id, shell[0]).unwrap();
            let mut command = Command::new("tmux");
            command
                .args(["-L", &server.socket, "-f", "/dev/null"])
                .args(["new-session", "-d", "-x", "150", "-s", &id])
                .args(["-e", &format!("HOME={}", dir.display())]);
            for var in &integration.vars {
                // Quem roda o teste pode ter um ZDOTDIR.
                let is_personal = var.starts_with("SURUBASH_ZDOTDIR=");
                let var = if is_personal {
                    "SURUBASH_ZDOTDIR="
                } else {
                    var
                };
                command.args(["-e", var]);
            }
            let status = command
                .args(shell_command(&scope(&id), shell[0]))
                .args(&integration.args)
                .args(&shell[1..])
                .env_remove("TMUX")
                .status()
                .unwrap();
            assert!(status.success());
            Self { server, id }
        }

        fn status(&self) -> Option<Status> {
            Status::read(&self.server.dir, &self.id)
        }

        fn wait_idle(&self) {
            wait_until("shell parado", || {
                self.status().is_some_and(|status| status.running.is_none())
            });
        }

        fn wait_running(&self, command: &str) {
            wait_until(command, || {
                let running = self.status().and_then(|status| status.running);
                running.is_some_and(|running| running.command == command)
            });
        }

        /// Durante uma gravação, o arquivo fica vazio e o estado também é desconhecido.
        /// Por isso só vale com o mesmo conteúdo, completo, antes e depois da leitura.
        fn wait_unknown(&self) {
            let content = || fs::read(status::path(&self.server.dir, &self.id)).unwrap();
            wait_until("estado desconhecido", || {
                let before = content();
                before.ends_with(b"\n") && self.status().is_none() && content() == before
            });
        }

        /// O bash grava o estado em um subshell, que por um instante ainda está em
        /// primeiro plano.
        fn wait_not_busy(&self) {
            wait_until("terminal desocupado", || !self.is_busy());
        }

        /// Abre um `sleep` e espera ele receber as teclas no lugar do shell.
        fn sleep(&self) {
            self.keys(&["sleep 60", "Enter"]);
            self.wait_running("sleep 60");
            let format = ["display", "-p", "-t", &self.id, "#{pane_current_command}"];
            wait_until("sleep em primeiro plano", || {
                let command = tmux(&self.server.socket, &format).unwrap();
                command.is_some_and(|command| command == b"sleep\n")
            });
        }

        fn keys(&self, keys: &[&str]) {
            let args = [&["send-keys", "-t", &self.id], keys].concat();
            tmux(&self.server.socket, &args).unwrap().unwrap();
        }

        /// Executa `command` e devolve o código e o texto registrados.
        fn run(&self, command: &str) -> (i32, String) {
            let last = || self.status().and_then(|status| status.last);
            let before = last();
            self.keys(&["-l", command]);
            self.keys(&["Enter"]);
            wait_until(command, || last().is_some() && last() != before);
            self.wait_idle();
            let last = self.status().unwrap().last.unwrap();
            (last.code, last.command)
        }

        fn screen(&self) -> String {
            let args = ["capture-pane", "-pJ", "-S", "-", "-t", &self.id];
            let screen = tmux(&self.server.socket, &args)
                .unwrap()
                .unwrap_or_default();
            let screen = String::from_utf8_lossy(&screen);
            // O zsh completa com espaços a linha anterior ao prompt.
            screen
                .lines()
                .map(|line| line.trim_end().to_owned() + "\n")
                .collect()
        }

        fn wait_screen(&self, text: &str) {
            let limit = Instant::now() + Duration::from_secs(10);
            while !self.screen().contains(text) {
                assert!(
                    Instant::now() < limit,
                    "sem {text:?} em {:?}",
                    self.screen()
                );
                thread::sleep(Duration::from_millis(50));
            }
        }

        fn is_busy(&self) -> bool {
            is_busy(&self.server.socket, &self.server.dir, &self.id).unwrap()
        }

        fn file(&self, name: &str) -> String {
            self.server.dir.join(name).display().to_string()
        }
    }

    const ZSH_FILES: &[(&str, &str)] = &[(".zshrc", "PROMPT='<%?> '")];
    const BASH_FILES: &[(&str, &str)] = &[(".bashrc", "PS1='<$?> '")];

    fn acompanha_os_comandos(shell: &str, files: &[(&str, &str)]) {
        let terminal = Integrated::open(&format!("{shell}-comandos"), &[shell], files);
        terminal.wait_idle();
        assert_eq!(terminal.status(), Some(Status::default()));
        terminal.wait_not_busy();

        assert_eq!(terminal.run("(exit 3)"), (3, "(exit 3)".into()));
        terminal.wait_screen("<3>");
        let before = terminal.status();

        // Nada disto é um comando.
        terminal.keys(&["Enter", "Space", "Enter"]);
        terminal.keys(&["abc", "C-c"]);
        terminal.keys(&["if )", "Enter"]);
        // "parse error" no zsh e "syntax error" no bash.
        wait_until("erro de sintaxe", || {
            terminal.screen().contains(" error near")
        });
        assert_eq!(terminal.status(), before);
        terminal.wait_not_busy();

        // Laços só com comandos internos, no shell e em um subshell.
        let file = terminal.file("fim");
        for command in [
            "while [ ! -e F ]; do :; done",
            "(until [ -e F ]; do :; done)",
        ] {
            let command = command.replace('F', &file);
            terminal.keys(&["-l", &command]);
            terminal.keys(&["Enter"]);
            terminal.wait_running(&command);
            assert!(terminal.is_busy());
            // O último resultado continua disponível.
            assert!(terminal.status().unwrap().last.is_some());
            fs::write(&file, "").unwrap();
            terminal.wait_idle();
            let last = terminal.status().unwrap().last.unwrap();
            assert_eq!((last.code, last.command), (0, command));
            assert!(last.end >= last.start && last.end <= status::now());
            fs::remove_file(&file).unwrap();
        }

        terminal.sleep();
        terminal.keys(&["C-c"]);
        terminal.wait_idle();
        assert_eq!(terminal.status().unwrap().last.unwrap().code, 130);

        terminal.sleep();
        terminal.keys(&["C-z"]);
        terminal.wait_idle();
        assert_eq!(terminal.status().unwrap().last.unwrap().code, 148);
        terminal.run("kill -9 %1");

        // Um shell que lê os comandos da entrada não está parado no prompt.
        let command = format!("echo 'until [ -e {file} ]; do :; done' | {shell}");
        terminal.keys(&["-l", &command]);
        terminal.keys(&["Enter"]);
        terminal.wait_running(&command);
        fs::write(&file, "").unwrap();
        terminal.wait_idle();

        terminal.keys(&["bash", "Enter"]);
        terminal.wait_unknown();
        terminal.keys(&["exit 4", "Enter"]);
        terminal.wait_idle();
        assert_eq!(terminal.status().unwrap().last.unwrap().code, 4);

        terminal.keys(&["-l", &format!("exec {shell}")]);
        terminal.keys(&["Enter"]);
        terminal.wait_unknown();
        terminal.wait_not_busy();
        forget(&terminal.server.dir, &terminal.id);
        terminal.keys(&["-l", "echo de pe"]);
        terminal.keys(&["Enter"]);
        terminal.wait_screen("\nde pe");
        assert!(!status::path(&terminal.server.dir, &terminal.id).exists());
    }

    #[test]
    fn acompanha_os_comandos_do_zsh() {
        acompanha_os_comandos("zsh", ZSH_FILES);
    }

    #[test]
    fn acompanha_os_comandos_do_bash() {
        acompanha_os_comandos("bash", BASH_FILES);
    }

    #[test]
    fn comandos_curtos_nao_apagam_a_ultima_tarefa_longa() {
        for shell in ["bash", "zsh"] {
            let terminal = Integrated::open(&format!("longa-{shell}"), &[shell], &[(".zshrc", "")]);
            let content = || {
                let path = status::path(&terminal.server.dir, &terminal.id);
                fs::read_to_string(path).unwrap()
            };
            terminal.wait_idle();
            // Um décimo de segundo, para não esperar dez.
            terminal.run("_surubash_long=10");
            assert_eq!(content().split('\x1f').count(), 7);
            terminal.run("sleep 0.2; (exit 4)");
            terminal.run("_surubash_long=1000");
            terminal.run("true");
            let content = content();
            let fields: Vec<&str> = content.trim_end().split('\x1f').collect();
            assert_eq!(fields[5..7], ["0", "true"]);
            assert_eq!(fields[9..], ["4", "sleep 0.2; (exit 4)"], "{shell}");
        }
    }

    #[test]
    fn a_funcao_claude_preserva_a_chamada_e_a_configuracao_do_usuario() {
        let rc = "alias claude='claude --meu'\n";
        for shell in ["bash", "zsh"] {
            let files = [(".bashrc", rc), (".zshrc", rc)];
            let terminal = Integrated::open(&format!("claude-{shell}"), &[shell], &files);
            let program = terminal.file("programa");
            let script = "#!/bin/sh\nprintf '[%s]' \"$@\"; cat; exit 7\n";
            fs::write(&program, script).unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
            terminal.wait_idle();
            // O programa do teste não pode ser executado: abriria a janela.
            terminal.run(&format!("_surubash_bin={program}"));
            let output = terminal.file("saida");
            let line = format!("echo entrada | claude 'a  b' '' '*' > {output}");
            assert_eq!(terminal.run(&line).0, 7, "{shell}");
            let expected = "[--claude][--meu][a  b][][*]entrada\n";
            assert_eq!(fs::read_to_string(&output).unwrap(), expected, "{shell}");

            // Uma função do usuário fica no lugar da nossa.
            terminal.run("unalias claude; function claude { return 5; }");
            assert_eq!(terminal.run("claude").0, 5);
        }
    }

    #[test]
    fn uma_sessao_do_claude_nao_conta_como_tarefa_longa() {
        for shell in ["bash", "zsh"] {
            let terminal =
                Integrated::open(&format!("sessao-{shell}"), &[shell], &[(".zshrc", "")]);
            let (dir, id) = (&terminal.server.dir, &terminal.id);
            terminal.wait_idle();
            // Um décimo de segundo, para não esperar dez.
            terminal.run("_surubash_long=10");
            let session = |code: i32| {
                let line = format!("sleep 0.4; (exit {code})");
                terminal.keys(&["-l", &line]);
                terminal.keys(&["Enter"]);
                terminal.wait_running(&line);
                let start = status::running_since(dir, id).unwrap();
                let record = format!("{{\"command\":\"{start}\",\"session\":\"\"}}");
                fs::write(agent::path(dir, id), record).unwrap();
                terminal.wait_idle();
                assert_eq!(terminal.status().unwrap().last.unwrap().code, code);
            };
            let long = || {
                let content = fs::read_to_string(status::path(dir, id)).unwrap();
                let fields: Vec<&str> = content.trim_end().split('\x1f').skip(7).collect();
                fields.join(" ")
            };
            session(3);
            assert_eq!(long(), "-", "{shell}");
            terminal.run("true");
            assert_eq!(long(), "-", "{shell}");
            terminal.run("sleep 0.2; (exit 4)");
            assert!(long().ends_with(" 4 sleep 0.2; (exit 4)"), "{shell}");
            session(5);
            assert!(long().ends_with(" 4 sleep 0.2; (exit 4)"), "{shell}");
        }
    }

    #[test]
    fn shell_morto_no_meio_do_comando_nao_fica_processando() {
        for (shell, files) in [("zsh", ZSH_FILES), ("bash", BASH_FILES)] {
            let terminal = Integrated::open(&format!("{shell}-morto"), &[shell], files);
            terminal.wait_idle();
            terminal.keys(&["while :; do :; done", "Enter"]);
            terminal.wait_running("while :; do :; done");
            let format = ["display", "-p", "-t", &terminal.id, "#{pane_pid}"];
            let pid = tmux(&terminal.server.socket, &format).unwrap().unwrap();
            let pid = String::from_utf8(pid).unwrap();
            let status = Command::new("kill").args(["-9", pid.trim()]).status();
            assert!(status.unwrap().success());
            terminal.wait_unknown();
        }
    }

    #[test]
    fn preserva_a_configuracao_do_bash() {
        let bashrc = r#"
            source ~/extra
            alias local='echo alias' read='echo alias' printf='echo alias'
            set -o noclobber -o nounset
            HISTCONTROL=ignoreboth
            PS1='<$?> '
            PS0='[ps0]'
            trap 'debug+=("$BASH_COMMAND")' DEBUG
            PROMPT_COMMAND=('echo "lista:$?"' 'debug=()')
        "#;
        let extra = "carregado=sim";
        let files = [(".bashrc", bashrc), ("extra", extra)];
        let terminal = Integrated::open("bash-config", &["bash"], &files);

        // O segundo item zera `debug`. A integração vem depois e não pode aparecer.
        assert_eq!(terminal.run("echo ${#debug[@]}$carregado").0, 0);
        terminal.wait_screen("[ps0]1sim");
        terminal.run("(exit 5)");
        terminal.wait_screen("lista:5\n<5>");
        assert_eq!(terminal.run("echo repetido").1, "echo repetido");
        // Descartado do histórico: o texto não pode ser o do comando anterior.
        assert_eq!(terminal.run(" echo escondido").1, "");
        assert_eq!(terminal.run("echo visivel").1, "echo visivel");
        // No Arch, o arquivo do sistema marca que foi lido.
        let system = fs::read_to_string("/etc/bash.bashrc").unwrap_or_default();
        if system.contains("BASHRCSOURCED=\"Y\"") {
            terminal.run("echo sistema:$BASHRCSOURCED");
            terminal.wait_screen("]sistema:Y");
        }

        // Redefinições como as de um `source ~/.bashrc`.
        assert_eq!(terminal.run("PROMPT_COMMAND='echo texto'").0, 0);
        assert_eq!(terminal.run("(exit 6)").0, 6);
        terminal.keys(&["-l", "PROMPT_COMMAND=('echo outra')"]);
        terminal.keys(&["Enter"]);
        terminal.wait_screen("]outra\n<0>");
        assert_eq!(terminal.run("(exit 7)").0, 7);
        // Sem o PS0, o estado é apagado antes do prompt em que `fim` é digitado.
        terminal.keys(&["PS0=", "Enter"]);
        terminal.keys(&["-l", "echo fim"]);
        terminal.keys(&["Enter"]);
        terminal.wait_screen("\nfim");
        assert_eq!(terminal.status(), None);
    }

    #[test]
    fn preserva_a_configuracao_do_zsh() {
        let zshrc = r#"
            alias local='echo alias' read='echo alias' printf='echo alias'
            setopt no_clobber no_unset ksh_arrays sh_word_split
            HISTFILE=${ZDOTDIR:-$HOME}/historico HISTSIZE=10 SAVEHIST=10
            setopt inc_append_history
            ordem+=:zshrc
            PROMPT='<%?> '
            ultimo() { echo "ultimo:$?" }
            precmd_functions=(ultimo)
        "#;
        let files = [
            (".zshenv", "export ZDOTDIR=~/zsh; ordem=zshenv"),
            ("zsh/.zprofile", "ordem+=:zprofile"),
            ("zsh/.zshrc", zshrc),
            ("zsh/.zlogin", "ordem+=:zlogin"),
        ];
        let terminal = Integrated::open("zsh-config", &["zsh", "-l"], &files);
        terminal.run("echo $ordem:${SURUBASH_ZDOTDIR-nada}");
        terminal.wait_screen("\nzshenv:zprofile:zshrc:zlogin:nada");
        assert_eq!(terminal.run("(exit 5)"), (5, "(exit 5)".into()));
        terminal.wait_screen("ultimo:5\n<5>");
        // Como um `source ~/.zshrc`. O comando seguinte recupera a integração.
        terminal.keys(&["precmd_functions=(ultimo)", "Enter"]);
        terminal.wait_running("precmd_functions=(ultimo)");
        assert_eq!(terminal.run("(exit 7)"), (7, "(exit 7)".into()));
        let history = fs::read_to_string(terminal.file("zsh/historico")).unwrap();
        assert!(history.contains("(exit 5)"));
        assert!(!terminal.server.dir.join("shell/historico").exists());
    }

    /// Terminais com a configuração real do tmux, abertos como a janela abre.
    struct Restored {
        server: Server,
        id: String,
        shell: &'static str,
    }

    impl Drop for Restored {
        fn drop(&mut self) {
            close(&self.server.socket, &self.id).unwrap();
        }
    }

    impl Restored {
        fn new(name: &str, shell: &'static str) -> Self {
            let id = format!("test-{}-{name}", std::process::id());
            let server = Server {
                dir: env::temp_dir().join(format!("surubash-{id}")),
                socket: format!("surubash-{id}"),
            };
            install_assets(&server.dir).unwrap();
            for (name, content) in ZSH_FILES.iter().chain(BASH_FILES) {
                fs::write(server.dir.join(name), content).unwrap();
            }
            // Mantém o servidor vivo quando o terminal termina.
            let restored = Self { server, id, shell };
            restored.start("outro", &["cat".into()]);
            restored
        }

        fn start(&self, id: &str, command: &[String]) {
            let dir = &self.server.dir;
            let mut tmux = Command::new("tmux");
            tmux.args(["-L", &self.server.socket, "-f"])
                .arg(dir.join("tmux.conf"))
                .args(["new-session", "-d", "-x", "100", "-y", "10", "-s", id])
                .args(["-e", &format!("HOME={}", dir.display())]);
            for var in integration(dir, id, self.shell).unwrap().vars {
                tmux.args(["-e", &var]);
            }
            let status = tmux
                .args(command)
                .env("SURUBASH_BIN", "false")
                .env("SURUBASH_DATA", dir)
                .env("HOME", dir)
                .env("ZDOTDIR", "")
                .env_remove("TMUX")
                .status();
            assert!(status.unwrap().success());
        }

        fn open(&self) {
            let dir = &self.server.dir;
            let mut command = shell_command(&free_scope(dir, &self.id), self.shell);
            command.extend(integration(dir, &self.id, self.shell).unwrap().args);
            if restore::is_prepared(dir, &self.id) {
                command = restore::command(dir, &self.id, command);
            }
            self.start(&self.id, &command);
            wait_until("prompt", || {
                Status::read(dir, &self.id).is_some_and(|status| status.running.is_none())
            });
        }

        fn restore(&self) {
            restore::prepare(&self.server.dir, &self.id).unwrap();
            self.open();
        }

        fn wait_replayed(&self) {
            wait_until("histórico no tmux", || {
                !restore::is_prepared(&self.server.dir, &self.id)
            });
        }

        fn run(&self, line: &str) {
            let socket = &self.server.socket;
            tmux(socket, &["send-keys", "-t", &self.id, "-l", line]).unwrap();
            tmux(socket, &["send-keys", "-t", &self.id, "Enter"]).unwrap();
        }

        fn capture(&self) -> String {
            let args = ["capture-pane", "-pJ", "-S", "-", "-t", &self.id];
            let text = tmux(&self.server.socket, &args).unwrap();
            String::from_utf8(text.unwrap_or_default()).unwrap()
        }

        fn save(&self) -> String {
            assert!(save_histories(&self.server.dir, &self.server.socket).unwrap());
            let path = self.server.dir.join("history").join(&self.id);
            fs::read_to_string(path).unwrap_or_default()
        }

        fn kill_server(&self) {
            let socket = &self.server.socket;
            let pid = tmux(socket, &["display", "-p", "#{pid}"]);
            let pid = String::from_utf8(pid.unwrap().unwrap()).unwrap();
            tmux(socket, &["kill-server"]).unwrap();
            let process = Path::new("/proc").join(pid.trim());
            wait_until("servidor encerrado", || !process.exists());
        }

        fn wait_closed(&self) {
            wait_until("sessão encerrada", || {
                !list(&self.server.socket).unwrap().contains(&self.id)
            });
        }

        /// Como o systemd faz ao encerrar a sessão do usuário.
        fn stop_scopes(&self) {
            let scopes = [scope(&self.id), scope(&format!("{}.*", self.id))];
            let mut command = Command::new("systemctl");
            // Falha se um dos dois não existe, o que é o normal.
            command.args(["--user", "--quiet", "stop"]).args(scopes);
            command.output().unwrap();
            self.wait_closed();
        }
    }

    #[test]
    fn so_o_fim_voluntario_tira_o_terminal_da_lista() {
        for shell in ["zsh", "bash"] {
            let terminal = Restored::new(&format!("{shell}-fim"), shell);
            let ended = || restore::has_ended(&terminal.server.dir, &terminal.id);
            for line in ["", "sleep 60"] {
                terminal.open();
                terminal.run(line);
                if !line.is_empty() {
                    wait_until("comando", || {
                        is_busy(&terminal.server.socket, &terminal.server.dir, &terminal.id)
                            .unwrap()
                    });
                }
                terminal.stop_scopes();
                assert!(!ended(), "{shell} encerrado com {line:?}");
            }
            for line in ["exit", "exit 1"] {
                terminal.open();
                terminal.run(line);
                terminal.wait_closed();
                assert!(ended(), "{shell} com {line:?}");
                forget(&terminal.server.dir, &terminal.id);
                assert!(!ended());
            }
        }
    }

    #[test]
    fn restaura_historico_e_pasta_sem_executar_nada() {
        for shell in ["zsh", "bash"] {
            let terminal = Restored::new(&format!("{shell}-volta"), shell);
            let dir = fs::canonicalize(&terminal.server.dir).unwrap();
            let folder = dir.join("#{pid} #(touch x) $(touch x) 'ç;");
            fs::create_dir(&folder).unwrap();
            terminal.open();
            // Pela shell, o nome precisaria de escape.
            std::os::unix::fs::symlink(&folder, dir.join("atalho")).unwrap();
            terminal.run(&format!("cd -P {}/atalho", dir.display()));
            terminal.run("echo x >> ../execucoes; printf '\\033[31mverm\\033[0m\\n'");
            let count = || fs::read_to_string(dir.join("execucoes")).unwrap_or_default();
            wait_until("comando", || count() == "x\n");
            // Desvinculado do shell, este processo mantém o escopo antigo ativo.
            terminal.run("(setsid sleep 60 &); echo pronto");
            wait_until("saída", || terminal.capture().contains("\npronto"));
            wait_until("pasta", || {
                current_dir(&terminal.server.socket, &terminal.id).as_ref() == Some(&folder)
            });
            assert!(terminal.save().contains("\x1b[31mverm"));
            let saved = dir.join(restore::FOLDERS).join(&terminal.id);
            assert_eq!(fs::read(&saved).unwrap(), folder.as_os_str().as_bytes());
            let last = Status::read(&dir, &terminal.id);
            assert!(last.as_ref().is_some_and(|status| status.last.is_some()));
            terminal.kill_server();

            // Uma tarefa longa, terminada e já vista, antes do último comando.
            let path = status::path(&dir, &terminal.id);
            let old = fs::read_to_string(&path).unwrap();
            let long = "\x1f1.00\x1f20.00\x1f2\x1fmake\n";
            fs::write(&path, old.trim_end_matches('\n').to_owned() + long).unwrap();
            let task = status::last_long(&dir, &terminal.id).unwrap().unwrap();
            fs::write(alert::seen_path(&dir, &terminal.id), "1000 20000").unwrap();
            for round in 1..=2 {
                terminal.start("outro", &["cat".into()]);
                let before = fs::read(dir.join("history").join(&terminal.id)).unwrap();
                terminal.restore();
                assert_eq!(Status::read(&dir, &terminal.id), last);
                let kept = status::last_long(&dir, &terminal.id).unwrap().unwrap();
                assert_eq!(kept, task);
                assert!(alert::is_seen(&dir, &terminal.id, &kept));
                // Antes de o tmux ler tudo, o arquivo salvo não pode mudar.
                assert_eq!(terminal.save().as_bytes(), before);
                terminal.wait_replayed();
                let screen = terminal.capture();
                assert_eq!(screen.matches("── Terminal restaurado").count(), round);
                assert_eq!(screen.matches("\npronto").count(), 1, "{screen}");
                let (above, below) = screen.rsplit_once("── Terminal restaurado").unwrap();
                assert!(above.contains("\nverm\n") && below.contains("<0>"));
                assert!(terminal.save().contains("\x1b[31mverm"));
                let current = current_dir(&terminal.server.socket, &terminal.id);
                assert_eq!(current.as_ref(), Some(&folder));
                assert_eq!(count(), "x\n");
                assert!(!folder.join("x").exists() && !dir.join("x").exists());
                terminal.kill_server();
            }

            fs::remove_dir(&folder).unwrap();
            terminal.start("outro", &["cat".into()]);
            terminal.restore();
            let current = current_dir(&terminal.server.socket, &terminal.id);
            assert_eq!(current, Some(dir.clone()), "pasta apagada");
            terminal.stop_scopes();
            for file in ["history", restore::FOLDERS, restore::DIR, status::DIR] {
                let mode = fs::metadata(dir.join(file).join(&terminal.id)).unwrap();
                assert_eq!(mode.permissions().mode() & 0o777, 0o600, "{file}");
            }
            forget(&dir, &terminal.id);
            let left = restore::files(&dir, &terminal.id);
            assert!(!left.iter().any(|file| file.exists()));
        }
    }

    #[test]
    fn tela_alternativa_nao_esconde_o_historico() {
        let terminal = Restored::new("alternativa", "bash");
        terminal.open();
        for lines in [3, 30] {
            terminal.run(&format!("clear; tmux -V; seq -f linha-%g {lines}"));
            terminal.run("printf '\\033[?1049h\\033[3Heditor'; read; printf '\\033[?1049l'");
            wait_until("editor", || terminal.capture().contains("\neditor"));
            let saved = terminal.save();
            assert!(!saved.contains("\neditor"), "{saved}");
            for line in 1..=lines {
                let text = format!("\nlinha-{line}\n");
                assert_eq!(saved.matches(&text).count(), 1, "{text} em {saved}");
            }
            terminal.run("");
            wait_until("fim do editor", || !terminal.capture().contains("\neditor"));
        }
    }

    #[test]
    fn fechar_durante_o_salvamento_nao_deixa_historico() {
        let terminal = Restored::new("fechado", "bash");
        let Server { dir, socket } = &terminal.server;
        for _ in 0..5 {
            terminal.open();
            let closed = std::sync::atomic::AtomicBool::new(false);
            thread::scope(|scope| {
                scope.spawn(|| {
                    while !closed.load(std::sync::atomic::Ordering::Relaxed) {
                        save_histories(dir, socket).unwrap();
                    }
                });
                wait_until("histórico", || {
                    dir.join("history").join(&terminal.id).exists()
                });
                close(socket, &terminal.id).unwrap();
                forget(dir, &terminal.id);
                closed.store(true, std::sync::atomic::Ordering::Relaxed);
            });
            let left = restore::files(dir, &terminal.id);
            assert!(!left.iter().any(|file| file.exists()));
            let old = scope(&terminal.id);
            wait_until("escopo encerrado", || {
                let args = ["--user", "--quiet", "is-active", &old];
                let status = Command::new("systemctl").args(args).status();
                !status.unwrap().success()
            });
        }
    }

    #[test]
    fn le_o_grupo_em_primeiro_plano() {
        assert!(!has_foreground_command("10 (a) b) S 1 10 10 34816 10 0"));
        assert!(has_foreground_command("10 (a) b) S 1 10 10 34816 25 0"));
        assert!(!has_foreground_command(""));
    }

    #[test]
    fn para_quando_o_servidor_nao_existe() {
        assert!(!save_histories(Path::new("/"), "surubash-inexistente").unwrap());
    }
}
