//! Statusline passada ao Claude: grava o contexto e vira a do usuário, se houver.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;
use std::{fs, thread};

use serde_json::Value;

use crate::{agent, session, skills};

/// Valor de `--setting-sources` quando ele não é passado.
pub const SOURCES: &str = "user,project,local";
const LOCAL: &str = ".claude/settings.local.json";
/// Espera máxima pela gravação. A statusline do usuário não pode depender dela.
const LIMIT: Duration = Duration::from_millis(500);

/// Recebe de `launcher` as fontes de configuração e, se ele veio em `--settings`, o
/// comando do usuário. Só volta se não houver comando ou se ele não puder ser executado.
pub fn run(args: Vec<OsString>) -> i32 {
    let mut input = Vec::new();
    let _ = io::stdin().read_to_end(&mut input);
    let status: Value = serde_json::from_slice(&input).unwrap_or_default();

    let (done, recorded) = mpsc::channel();
    let copy = status.clone();
    thread::spawn(move || {
        agent::record_context(&copy);
        let _ = done.send(());
    });
    let _ = recorded.recv_timeout(LIMIT);

    let mut args = args.into_iter();
    let sources = args.next().unwrap_or_default();
    let folder = status.pointer("/workspace/project_dir");
    let folder = Path::new(folder.and_then(Value::as_str).unwrap_or("."));
    let find = || find_command(folder, &sources.to_string_lossy()).map(OsString::from);
    let Some(command) = args.next().or_else(find) else {
        return 0;
    };
    match execute(&command, &input) {
        Ok(never) => match never {},
        Err(error) => {
            eprintln!("statusline: {error}");
            126
        }
    }
}

/// Como o Claude faz: `/bin/sh -c`, com o JSON em um socket e no mesmo processo, que ele
/// encerra quando chega uma atualização nova.
fn execute(command: &OsString, input: &[u8]) -> io::Result<std::convert::Infallible> {
    let (stdin, mut writer) = UnixStream::pair()?;
    // ponytail: o que não couber no socket (cerca de 200 KB) é cortado. O JSON tem 2 KB;
    // se crescer tanto, trocar o `exec` por um processo filho.
    writer.set_nonblocking(true)?;
    let _ = writer.write_all(input);
    let mut shell = Command::new("/bin/sh");
    shell.arg("-c").arg(command).stdin(OwnedFd::from(stdin));
    Err(shell.exec())
}

/// Comando que valeria sem o programa. As configurações gerenciadas ficam de fora: elas
/// também prevalecem sobre `--settings`, e o Claude nem chama este programa.
pub fn find_command(folder: &Path, sources: &str) -> Option<String> {
    let files = files(folder, sources, &skills::config_dir(), &session::home());
    files.iter().find_map(|file| {
        let settings: Value = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
        let command = settings.pointer("/statusLine/command")?.as_str()?;
        Some(command.to_owned())
    })
}

/// Arquivos de configuração, do que prevalece para o que cede.
fn files(folder: &Path, sources: &str, config: &Path, home: &Path) -> Vec<PathBuf> {
    let uses = |name| sources.split(',').any(|source| source.trim() == name);
    let mut files = Vec::new();
    if uses("local") {
        files.extend(repository(folder, home).map(|root| root.join(LOCAL)));
        files.push(folder.join(LOCAL));
    }
    if uses("project") {
        files.push(folder.join(".claude/settings.json"));
    }
    if uses("user") {
        files.push(config.join("settings.json"));
    }
    files
}

/// Raiz do repositório em que o Claude guarda a configuração local: em um worktree, a da
/// cópia principal. Uma raiz de outra pessoa ou na pasta pessoal não vale.
fn repository(folder: &Path, home: &Path) -> Option<PathBuf> {
    let root = folder.ancestors().find(|dir| dir.join(".git").exists())?;
    let root = main_checkout(root).unwrap_or_else(|| root.to_owned());
    let owner = fs::metadata("/proc/self").ok()?.uid();
    let is_ours = |path: &Path| fs::metadata(path).is_ok_and(|data| data.uid() == owner);
    let owned = ["", ".git", ".claude"].iter().all(|name| {
        let path = root.join(name);
        is_ours(&path) || !path.exists()
    });
    (owned && root != home).then_some(root)
}

/// `None` se `root` não é um worktree ligado a outra cópia.
fn main_checkout(root: &Path) -> Option<PathBuf> {
    let link = fs::read_to_string(root.join(".git")).ok()?;
    let git = root.join(link.strip_prefix("gitdir:")?.trim());
    let common = fs::read_to_string(git.join("commondir")).ok()?;
    let common = fs::canonicalize(git.join(common.trim())).ok()?;
    let is_checkout = common.file_name()? == ".git";
    is_checkout.then(|| common.parent().map(Path::to_owned))?
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("surubash-statusline-{name}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            fs::create_dir_all(&dir).unwrap();
            Self(fs::canonicalize(dir).unwrap())
        }

        fn write(&self, path: &str, content: &str) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn segue_a_precedencia_do_claude() {
        let folder = Folder::new("arquivos");
        folder.write("repo/.git/HEAD", "");
        let (root, home) = (folder.0.join("repo"), folder.0.join("casa"));
        let inside = root.join("sub");
        let list = |folder: &Path, sources: &str, home: &Path| -> Vec<String> {
            files(folder, sources, Path::new("/config"), home)
                .iter()
                .map(|file| match file.strip_prefix(&root) {
                    Ok(file) => file.display().to_string(),
                    Err(_) => file.display().to_string(),
                })
                .collect()
        };
        let [user, shared] = ["/config/settings.json", "sub/.claude/settings.json"];
        let near = "sub/.claude/settings.local.json";
        assert_eq!(list(&inside, SOURCES, &home), [LOCAL, near, shared, user]);
        assert_eq!(list(&inside, "user, project", &home), [shared, user]);
        assert!(list(&inside, "", &home).is_empty());
        // Com a raiz na pasta pessoal, a configuração local fica na pasta aberta.
        assert_eq!(list(&inside, SOURCES, &root), [near, shared, user]);
    }

    #[test]
    fn em_um_worktree_vale_a_copia_principal() {
        let folder = Folder::new("worktree");
        folder.write("repo/.git/worktrees/x/commondir", "../..\n");
        let git = folder.0.join("repo/.git/worktrees/x");
        folder.write("x/.git", &format!("gitdir: {}\n", git.display()));
        let find = |path: &str| repository(&folder.0.join(path), Path::new("/"));
        assert_eq!(find("x/sub"), Some(folder.0.join("repo")));
        // Um submódulo também tem `.git` como arquivo, mas é uma cópia própria.
        folder.write("repo/.git/modules/y/HEAD", "");
        folder.write("repo/y/.git", "gitdir: ../.git/modules/y\n");
        assert_eq!(find("repo/y"), Some(folder.0.join("repo/y")));
    }
}
