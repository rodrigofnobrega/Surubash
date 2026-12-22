//! Abre o Claude com os hooks do programa, sem alterar a configuração do usuário.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::{env, fs, io};

use serde_json::{Map, Value, json};

use crate::{agent, session};

/// Um arquivo por terminal, porque as opções do usuário podem ter segredos e, nos
/// argumentos, ficariam visíveis na lista de processos.
pub const DIR: &str = "settings";
const OPTION: &str = "--settings";
/// Eventos e filtro de cada um. Ver "Estado do Claude" no SPEC.md.
const HOOKS: [(&str, &str); 11] = [
    ("SessionStart", ""),
    ("SessionEnd", ""),
    ("UserPromptSubmit", ""),
    ("Stop", ""),
    ("StopFailure", ""),
    ("Interrupt", ""),
    ("PermissionRequest", ""),
    ("PostToolUse", ""),
    ("PostToolUseFailure", ""),
    ("PostToolBatch", ""),
    (
        "Notification",
        "agent_needs_input|elicitation_dialog|idle_prompt",
    ),
];

/// Vira o Claude, com o mesmo processo. Só volta se ele não puder ser executado.
pub fn run(args: Vec<OsString>) -> i32 {
    let mut command = Command::new("claude");
    if let Some(settings) = integrate(&args) {
        command.arg(OPTION).arg(settings);
        command.args(split(&args).1);
        command.env(agent::PROCESS, process::id().to_string());
    } else {
        command.args(args);
    }
    let error = command.exec();
    if error.kind() == io::ErrorKind::NotFound {
        eprintln!("claude: comando não encontrado");
        return 127;
    }
    eprintln!("claude: {error}");
    126
}

/// Grava as opções do usuário somadas aos hooks. `None` se não der: o Claude abre como
/// foi chamado e mostra o próprio erro, se as opções forem inválidas.
fn integrate(args: &[OsString]) -> Option<PathBuf> {
    let (dir, id) = agent::terminal()?;
    if !agent::path(&dir, &id).exists() {
        return None;
    }
    let mut settings = match split(args).0 {
        Some(user) => parse(user)?,
        None => Map::new(),
    };
    add_hooks(&mut settings, &env::current_exe().ok()?)?;
    let path = dir.join(DIR).join(id);
    let content = serde_json::to_vec(&settings).ok()?;
    session::write_private(&path, &content).ok()?;
    Some(path)
}

/// Separa o valor de `--settings` dos outros argumentos. Com a opção repetida, o Claude
/// só usa a última: por isso os hooks não podem ir em uma segunda.
fn split(args: &[OsString]) -> (Option<&OsStr>, Vec<&OsStr>) {
    let (mut settings, mut rest) = (None, Vec::new());
    let mut args = args.iter().map(OsString::as_os_str);
    while let Some(arg) = args.next() {
        if arg == "--" {
            rest.push(arg);
            rest.extend(args);
            break;
        }
        let inline = arg.as_bytes().strip_prefix(b"--settings=");
        if let Some(value) = inline {
            settings = Some(OsStr::from_bytes(value));
        } else if arg == OPTION {
            // Sem valor, o Claude explica o erro.
            settings = Some(args.next().unwrap_or_default());
        } else {
            rest.push(arg);
        }
    }
    (settings, rest)
}

/// Aceita o mesmo que o Claude: um arquivo ou o próprio JSON.
fn parse(settings: &OsStr) -> Option<Map<String, Value>> {
    let text = settings.as_bytes().trim_ascii();
    if text.starts_with(b"{") {
        return serde_json::from_slice(text).ok();
    }
    serde_json::from_slice(&fs::read(settings).ok()?).ok()
}

/// `None` se os hooks do usuário não têm o formato esperado.
fn add_hooks(settings: &mut Map<String, Value>, program: &Path) -> Option<()> {
    let program = program.to_str()?.replace('\'', r"'\''");
    // Um hook que falha ou escreve algo aparece na conversa.
    let command = format!("'{program}' --hook >/dev/null 2>&1 || :");
    let hook = json!({"type": "command", "command": command, "timeout": 5});
    let hooks = settings.entry("hooks").or_insert_with(|| json!({}));
    for (event, matcher) in HOOKS {
        let groups = hooks.as_object_mut()?.entry(event);
        let groups = groups.or_insert_with(|| json!([])).as_array_mut()?;
        groups.push(json!({"matcher": matcher, "hooks": [hook]}));
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn separa_as_opcoes_do_usuario() {
        for (given, settings, rest) in [
            (&["-c"][..], None, &["-c"][..]),
            (&["--settings", "a", "oi"], Some("a"), &["oi"]),
            (&["x", "--settings=a", "--settings", "b"], Some("b"), &["x"]),
            (&["--", "--settings", "a"], None, &["--", "--settings", "a"]),
            (&["--settings"], Some(""), &[]),
        ] {
            let given = args(given);
            let expected = (
                settings.map(OsStr::new),
                rest.iter().map(OsStr::new).collect(),
            );
            assert_eq!(split(&given), expected);
        }
    }

    #[test]
    fn soma_os_hooks_aos_do_usuario() {
        let user = r#" {"model": "opus", "hooks": {"Stop": [{"hooks": []}], "PreToolUse": [1]}}"#;
        let mut settings = parse(OsStr::new(user)).unwrap();
        add_hooks(&mut settings, Path::new("/a'b/surubash")).unwrap();
        assert_eq!(settings["model"], "opus");
        let hooks = &settings["hooks"];
        assert_eq!(hooks["PreToolUse"], json!([1]));
        assert_eq!(hooks["Stop"][0], json!({"hooks": []}));
        let command = &hooks["Stop"][1]["hooks"][0]["command"];
        assert_eq!(command, r"'/a'\''b/surubash' --hook >/dev/null 2>&1 || :");
        for (event, _) in HOOKS {
            assert!(hooks[event].is_array(), "{event}");
        }

        for invalid in ["", "{", "[]", "/nao/existe"] {
            assert!(parse(OsStr::new(invalid)).is_none(), "{invalid:?}");
        }
        for hooks in [json!([]), json!({"Stop": 1})] {
            let mut settings = Map::from_iter([("hooks".into(), hooks)]);
            assert!(add_hooks(&mut settings, Path::new("x")).is_none());
        }
    }
}
