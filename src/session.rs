use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use std::{env, thread};

use crate::alert;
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

pub fn home() -> PathBuf {
    env::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

pub fn install_assets(dir: &Path) -> io::Result<()> {
    for sub in ["shell", "history", status::DIR, alert::DIR] {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir.join(sub))?;
    }
    let assets: [(&str, &[u8]); 4] = [
        ("tmux.conf", include_bytes!("../assets/tmux.conf")),
        ("shell/.zshenv", include_bytes!("../assets/shell/.zshenv")),
        ("shell/bashrc", include_bytes!("../assets/shell/bashrc")),
        (
            "shell/integration.sh",
            include_bytes!("../assets/shell/integration.sh"),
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
    let dir = dir.display();
    let mut argv = scope_command(&[]);
    argv.extend(["env", "-u", "TMUX", "-u", "VTE_VERSION"].map(String::from));
    argv.push(format!("SURUBASH_BIN={}", env::current_exe()?.display()));
    argv.extend(["tmux", "-L", socket, "-f"].map(String::from));
    argv.push(format!("{dir}/tmux.conf"));
    argv.extend(["new-session", "-A", "-s", id].map(String::from));

    argv.extend(["-e".into(), format!("SURUBASH_TERMINAL={id}")]);
    for var in integration.vars {
        argv.extend(["-e".into(), var]);
    }
    argv.extend(shell_command(id, &shell));
    argv.extend(integration.args);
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
    Ok(integration)
}

/// O escopo próprio de cada terminal reúne todos os processos dele, inclusive os
/// que saíram da árvore do shell, para que `close` alcance todos.
fn shell_command(id: &str, shell: &str) -> Vec<String> {
    let mut argv = scope_command(&[
        &format!("--unit={}", scope(id)),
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

/// Encerra o shell e todos os processos do terminal. O systemd envia SIGTERM e
/// SIGHUP e, após o prazo do escopo, SIGKILL, mesmo que a janela já tenha fechado.
pub fn close(socket: &str, id: &str) -> io::Result<()> {
    Command::new("systemctl")
        .args(["--user", "--quiet", "--no-block", "stop", &scope(id)])
        .output()?;
    tmux(socket, &["kill-session", "-t", &format!("={id}")])?;
    Ok(())
}

/// Apaga o histórico e o estado de um terminal que não volta mais.
pub fn forget(dir: &Path, id: &str) {
    let _ = fs::remove_file(status::path(dir, id));
    let _ = fs::remove_file(alert::seen_path(dir, id));
    let _ = fs::remove_file(dir.join("history").join(id));
}

/// Copia o histórico para o disco até o servidor tmux terminar.
pub fn save_loop(dir: &Path) -> io::Result<()> {
    while save_histories(dir, SOCKET)? {
        thread::sleep(SAVE_INTERVAL);
    }
    Ok(())
}

fn save_histories(dir: &Path, socket: &str) -> io::Result<bool> {
    let Some(panes) = tmux(
        socket,
        &["list-panes", "-a", "-F", "#{pane_id} #{session_name}"],
    )?
    else {
        return Ok(false);
    };
    for pane in String::from_utf8_lossy(&panes).lines() {
        let Some((id, name)) = pane.split_once(' ') else {
            continue;
        };
        // `None` aqui é um terminal que fechou depois da listagem.
        if let Some(text) = tmux(socket, &["capture-pane", "-peJ", "-S", "-", "-t", id])? {
            write_private(&dir.join("history").join(name), &text)?;
        }
    }
    Ok(true)
}

fn tmux(socket: &str, args: &[&str]) -> io::Result<Option<Vec<u8>>> {
    let output = Command::new("tmux")
        .args(["-L", socket])
        .args(args)
        .output()?;
    Ok(output.status.success().then_some(output.stdout))
}

fn private_file() -> OpenOptions {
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
            .args(shell_command(id, shell))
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
                .args(shell_command(&id, shell[0]))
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
