//! Abre o Claude com os hooks e a statusline do programa, sem alterar a configuração do usuário.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::{env, fs, io};

use serde_json::{Map, Value, json};

use crate::{agent, session, statusline};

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

/// Grava as opções do usuário somadas aos hooks e à statusline. `None` se não der: o Claude abre como
/// foi chamado e mostra o próprio erro, se as opções forem inválidas.
fn integrate(args: &[OsString]) -> Option<PathBuf> {
    let (dir, id) = agent::terminal()?;
    if !agent::path(&dir, &id).exists() {
        return None;
    }
    let (user, rest) = split(args);
    let mut settings = match user {
        Some(user) => parse(user)?,
        None => Map::new(),
    };
    let program = session::program().ok()?;
    add_hooks(&mut settings, &program)?;
    add_statusline(&mut settings, &program, sources(&rest).to_str()?)?;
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
    let program = quote(program.to_str()?);
    // Um hook que falha ou escreve algo aparece na conversa.
    let command = format!("{program} --hook >/dev/null 2>&1 || :");
    let hook = json!({"type": "command", "command": command, "timeout": 5});
    let hooks = settings.entry("hooks").or_insert_with(|| json!({}));
    for (event, matcher) in HOOKS {
        let groups = hooks.as_object_mut()?.entry(event);
        let groups = groups.or_insert_with(|| json!([])).as_array_mut()?;
        groups.push(json!({"matcher": matcher, "hooks": [hook]}));
    }
    Some(())
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Configurações que o Claude vai ler, segundo o último `--setting-sources`.
fn sources<'a>(args: &[&'a OsStr]) -> &'a OsStr {
    let options = args.iter().take_while(|arg| **arg != "--");
    let values = options.enumerate().filter_map(|(index, arg)| {
        let inline = arg.as_bytes().strip_prefix(b"--setting-sources=");
        let next = || args.get(index + 1).filter(|_| *arg == "--setting-sources");
        inline.map(OsStr::from_bytes).or_else(|| next().copied())
    });
    values.last().unwrap_or(OsStr::new(statusline::SOURCES))
}

/// Põe a statusline do programa no lugar da do usuário, que ela executa. As outras opções
/// dela não são tocadas, e o Claude as soma às dos arquivos de configuração. `None` se a
/// do usuário não tem o formato esperado.
fn add_statusline(settings: &mut Map<String, Value>, program: &Path, sources: &str) -> Option<()> {
    let line = settings.entry("statusLine").or_insert_with(|| json!({}));
    let line = line.as_object_mut()?;
    let user = match line.get("command") {
        Some(command) => Some(command.as_str()?.to_owned()),
        None => None,
    };
    let program = quote(program.to_str()?);
    let argument = user.as_deref().map(quote).unwrap_or_default();
    let find = || statusline::find_command(&env::current_dir().ok()?, sources);
    // Se o programa sumir com o Claude aberto, vale a do usuário, na linha de baixo.
    let fallback = user.or_else(find).unwrap_or_default();
    let sources = quote(sources);
    let command =
        format!("[ -x {program} ] && exec {program} --statusline {sources} {argument}\n{fallback}");
    line.insert("type".into(), "command".into());
    line.insert("command".into(), command.into());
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
    fn le_as_fontes_de_configuracao() {
        for (given, expected) in [
            (&["-c"][..], statusline::SOURCES),
            (&["--setting-sources", "user", "oi"], "user"),
            (&["--setting-sources=user", "--setting-sources=a,b"], "a,b"),
            (&["--setting-sources="], ""),
            (&["--", "--setting-sources", "user"], statusline::SOURCES),
        ] {
            let given: Vec<&OsStr> = given.iter().map(OsStr::new).collect();
            assert_eq!(sources(&given), expected);
        }
    }

    #[test]
    fn a_statusline_guarda_a_do_usuario() {
        let user = json!({"type": "command", "command": "echo 'oi'; exit 3", "padding": 2});
        let mut settings = Map::from_iter([("statusLine".into(), user)]);
        let run = |settings: &Map<String, Value>| {
            let command = settings["statusLine"]["command"].as_str().unwrap();
            let output = Command::new("/bin/sh").args(["-c", command]).output();
            let output = output.unwrap();
            (
                output.status.code(),
                String::from_utf8(output.stdout).unwrap(),
            )
        };
        let mut missing = settings.clone();
        // No lugar do programa, `echo` mostra o que ele recebe.
        add_statusline(&mut settings, Path::new("/bin/echo"), "user").unwrap();
        assert_eq!(settings["statusLine"]["padding"], 2);
        let expected = "--statusline user echo 'oi'; exit 3\n";
        assert_eq!(run(&settings), (Some(0), expected.into()));
        add_statusline(&mut missing, Path::new("/nao/existe"), "user").unwrap();
        assert_eq!(run(&missing), (Some(3), "oi\n".into()));

        for invalid in [json!(null), json!([]), json!({"command": 1})] {
            let mut settings = Map::from_iter([("statusLine".into(), invalid)]);
            assert!(add_statusline(&mut settings, Path::new("x"), "").is_none());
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
