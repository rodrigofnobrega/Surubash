use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use std::{env, thread};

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
    for sub in ["zsh", "history"] {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir.join(sub))?;
    }
    write_private(
        &dir.join("tmux.conf"),
        include_bytes!("../assets/tmux.conf"),
    )?;
    write_private(
        &dir.join("zsh/.zshenv"),
        include_bytes!("../assets/zsh/.zshenv"),
    )?;
    private_file().append(true).open(dir.join("events.tsv"))?;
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
    let dir = dir.display();
    let mut argv = scope_command(&[]);
    argv.extend(["env", "-u", "TMUX", "-u", "VTE_VERSION"].map(String::from));
    argv.push(format!("SURUBASH_BIN={}", env::current_exe()?.display()));
    argv.extend(["tmux", "-L", socket, "-f"].map(String::from));
    argv.push(format!("{dir}/tmux.conf"));
    argv.extend(["new-session", "-A", "-s", id].map(String::from));

    let mut vars = vec![
        format!("SURUBASH_TERMINAL={id}"),
        format!("SURUBASH_EVENTS={dir}/events.tsv"),
    ];
    if shell.ends_with("/zsh") {
        vars.push(format!("ZDOTDIR={dir}/zsh"));
        vars.push(format!(
            "SURUBASH_ZDOTDIR={}",
            env::var("ZDOTDIR").unwrap_or_default()
        ));
    }
    for var in vars {
        argv.extend(["-e".into(), var]);
    }
    argv.extend(shell_command(id, &shell));
    Ok(argv)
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

/// Diz se há um comando em primeiro plano: nesse caso, o terminal pertence a um
/// grupo de processos que não é o do shell.
// ponytail: não vê laços só com comandos internos do shell nem tarefas em segundo
// plano; os hooks de shell da #6 cobrem os primeiros.
pub fn is_busy(socket: &str, id: &str) -> io::Result<bool> {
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

/// Apaga o histórico de um terminal que não volta mais.
pub fn forget(dir: &Path, id: &str) {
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
        let events = dir.join("events.tsv");
        let status = Command::new("tmux")
            .args(["-L", &server.socket, "-f"])
            .arg(dir.join("tmux.conf"))
            .args(["new-session", "-d", "-s", "a", "-e", "SURUBASH_TERMINAL=a"])
            .args(["-e", &format!("SURUBASH_EVENTS={}", events.display())])
            .args(["-e", &format!("ZDOTDIR={}/zsh", dir.display())])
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
        let line = wait_for(&events, "\ta\tend\t3\t");
        assert!(line.contains("\ta\tstart\n"));

        assert!(save_histories(dir, &server.socket).unwrap());
        let history = dir.join("history/a");
        assert!(fs::read_to_string(&history).unwrap().contains("\nmarca"));
        for file in [&history, &events] {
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
            assert!(!is_busy(socket, id).unwrap(), "{shell} parado");
            tmux(socket, &["send-keys", "-t", id, &line, "Enter"]).unwrap();
            let pids = || fs::read_to_string(&children).unwrap_or_default();
            wait_until("processos iniciados", || pids().lines().count() == 2);
            assert!(is_busy(socket, id).unwrap(), "{shell} com comando");

            close(socket, id).unwrap();
            let alive = |pid: &str| Path::new("/proc").join(pid).exists();
            wait_until("processos encerrados", || !pids().lines().any(alive));
        }
        assert!(list(socket).unwrap().is_empty());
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
