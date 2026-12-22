use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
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

/// Abre a sessão, criando o servidor se preciso. O escopo do systemd separa o
/// servidor do processo da janela, que o KDE encerra junto com o aplicativo.
pub fn attach_command(dir: &Path, name: &str) -> io::Result<Vec<String>> {
    let shell = env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let dir = dir.display();
    let mut argv: Vec<String> = [
        "systemd-run",
        "--user",
        "--scope",
        "--quiet",
        "--collect",
        "--",
        "env",
        "-u",
        "TMUX",
        "-u",
        "VTE_VERSION",
    ]
    .map(String::from)
    .to_vec();
    argv.push(format!("SURUBASH_BIN={}", env::current_exe()?.display()));
    argv.extend(["tmux", "-L", SOCKET, "-f"].map(String::from));
    argv.push(format!("{dir}/tmux.conf"));
    argv.extend(["new-session", "-A", "-s", name].map(String::from));

    let mut vars = vec![
        format!("SURUBASH_TERMINAL={name}"),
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
    // Sem estas variáveis os programas não percebem o tmux. Com elas, o Claude copia
    // para o buffer do tmux em vez da área de transferência.
    argv.extend(["env", "-u", "TMUX", "-u", "TMUX_PANE"].map(String::from));
    argv.push(shell);
    Ok(argv)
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
fn write_private(path: &Path, content: &[u8]) -> io::Result<()> {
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

    #[test]
    fn para_quando_o_servidor_nao_existe() {
        assert!(!save_histories(Path::new("/"), "surubash-inexistente").unwrap());
    }
}
