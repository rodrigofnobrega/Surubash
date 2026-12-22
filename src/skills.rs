//! Leitura das skills e dos plugins do Claude, sem interface e sem gravar nada.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::{env, iter};

use serde::Deserialize;

use crate::session;

/// O cabeçalho fica no começo do arquivo, então o resto de um arquivo enorme não é lido.
const READ_LIMIT: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Skill {
    pub name: String,
    pub scope: &'static str,
    /// Nome do plugin a que pertence, com a situação dele.
    pub plugin: Option<String>,
    /// Descrição ou, se o arquivo é inválido, o motivo.
    pub content: Result<String, String>,
    pub path: PathBuf,
}

/// Item de `claude plugin list --json`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Plugin {
    id: String,
    version: Option<String>,
    /// Versão que o Claude carrega quando lê o plugin direto de `read_from_folder`.
    folder_version: Option<String>,
    scope: String,
    pub enabled: bool,
    install_path: Option<PathBuf>,
    read_from_folder: Option<PathBuf>,
    pub project_path: Option<PathBuf>,
    summary: Option<String>,
    errors: Vec<String>,
    notes: Vec<String>,
}

impl Plugin {
    pub fn name(&self) -> &str {
        self.id.split('@').next().unwrap_or_default()
    }

    pub fn source(&self) -> Option<&str> {
        self.id.split_once('@').map(|(_, source)| source)
    }

    pub fn version(&self) -> Option<&str> {
        let version = self.folder_version.as_deref().or(self.version.as_deref());
        version.filter(|version| *version != "unknown")
    }

    pub fn scope(&self) -> &str {
        match self.scope.as_str() {
            "user" => "pessoal",
            "project" => "projeto",
            "synced" => "conta",
            "managed" => "gerenciado",
            other => other,
        }
    }

    pub fn status(&self) -> &'static str {
        if self.enabled { "ativo" } else { "inativo" }
    }

    /// Erros e avisos do Claude sobre o plugin ou, sem eles, o resumo.
    pub fn details(&self) -> String {
        let messages: Vec<&str> = self
            .errors
            .iter()
            .chain(&self.notes)
            .map(String::as_str)
            .collect();
        if messages.is_empty() {
            return clean(self.summary.as_deref().unwrap_or_default());
        }
        clean(&messages.join(" "))
    }

    fn root(&self) -> Option<&Path> {
        let root = self
            .read_from_folder
            .as_deref()
            .or(self.install_path.as_deref());
        // O Claude devolve um caminho vazio para plugins que não carregou.
        root.filter(|path| path.is_absolute())
    }
}

pub fn parse_plugins(json: &[u8]) -> Result<Vec<Plugin>, String> {
    let mut plugins: Vec<Plugin> = serde_json::from_slice(json)
        .map_err(|_| "O Claude devolveu a lista de plugins em um formato desconhecido.")?;
    plugins.sort_by_key(|plugin| plugin.name().to_lowercase());
    Ok(plugins)
}

/// Um programa aberto pelo menu do sistema não recebe o PATH do shell, então o
/// local do instalador oficial é procurado à parte.
pub fn find_claude() -> Option<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&path)
        .chain([session::home().join(".local/bin")])
        .map(|dir| dir.join("claude"))
        .find(|file| is_executable(file))
}

fn is_executable(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(file).is_ok_and(|data| data.is_file() && data.permissions().mode() & 0o111 != 0)
}

pub fn config_dir() -> PathBuf {
    env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| session::home().join(".claude"))
}

/// Skills pessoais, da conta e do projeto em que está `folder`.
pub fn local(config: &Path, home: &Path, folder: Option<&Path>) -> Vec<Skill> {
    let personal = config.join("skills");
    let mut skills = scan(&personal, "pessoal", None);
    for account in subfolders(&personal.join("synced")) {
        skills.extend(scan(&account, "conta", None));
    }
    for dir in folder
        .map(|dir| project_dirs(dir, home))
        .unwrap_or_default()
    {
        skills.extend(scan(&dir.join(".claude/skills"), "projeto", None));
    }
    skills
}

/// De `folder` até a raiz do repositório. Fora de um repositório, sobe até a pasta
/// pessoal, sem incluí-la, ou até a raiz do sistema, como o Claude faz.
fn project_dirs(folder: &Path, home: &Path) -> Vec<PathBuf> {
    let home = fs::canonicalize(home).unwrap_or_else(|_| home.to_owned());
    let mut dirs = Vec::new();
    for dir in folder.ancestors().take_while(|dir| *dir != home) {
        dirs.push(dir.to_owned());
        // Em um worktree, `.git` é um arquivo.
        if dir.join(".git").exists() {
            break;
        }
    }
    dirs
}

pub fn from_plugins(plugins: &[Plugin]) -> Vec<Skill> {
    // Um plugin instalado em vários projetos aparece várias vezes, com a mesma pasta.
    // Os ativos vêm antes para prevalecer em `merge`.
    let (active, inactive): (Vec<_>, Vec<_>) = plugins.iter().partition(|plugin| plugin.enabled);
    active
        .into_iter()
        .chain(inactive)
        .filter_map(|plugin| {
            let label = format!("{} ({})", plugin.name(), plugin.status());
            Some(scan_plugin(plugin.root()?, &label))
        })
        .flatten()
        .collect()
}

fn scan_plugin(root: &Path, label: &str) -> Vec<Skill> {
    let declared = declared_folders(root);
    let default = root.join("skills");
    if declared.is_empty() && !default.is_dir() {
        return skill_in(root, "plugin", Some(label)).into_iter().collect();
    }
    iter::once(default)
        .chain(declared)
        .flat_map(|dir| match skill_in(&dir, "plugin", Some(label)) {
            Some(skill) => vec![skill],
            None => scan(&dir, "plugin", Some(label)),
        })
        .collect()
}

/// Pastas do campo `skills` do manifesto, que se somam à pasta padrão. As que
/// saem da pasta do plugin são ignoradas, como no Claude.
fn declared_folders(root: &Path) -> Vec<PathBuf> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Folders {
        One(String),
        Many(Vec<String>),
    }
    #[derive(Deserialize)]
    struct Manifest {
        skills: Option<Folders>,
    }

    let manifest = read_start(&root.join(".claude-plugin/plugin.json")).unwrap_or_default();
    let folders = match serde_json::from_str(&manifest) {
        Ok(Manifest {
            skills: Some(Folders::One(folder)),
        }) => vec![folder],
        Ok(Manifest {
            skills: Some(Folders::Many(folders)),
        }) => folders,
        _ => return Vec::new(),
    };
    let Ok(root) = fs::canonicalize(root) else {
        return Vec::new();
    };
    folders
        .iter()
        .filter_map(|folder| fs::canonicalize(root.join(folder)).ok())
        .filter(|folder| folder.starts_with(&root))
        .collect()
}

/// Junta as listas em ordem alfabética. O mesmo arquivo alcançado por caminhos
/// diferentes aparece uma vez, no primeiro escopo.
pub fn merge(lists: impl IntoIterator<Item = Vec<Skill>>) -> Vec<Skill> {
    let mut seen = HashSet::new();
    let mut skills: Vec<Skill> = lists
        .into_iter()
        .flatten()
        .filter(|skill| {
            seen.insert(fs::canonicalize(&skill.path).unwrap_or_else(|_| skill.path.clone()))
        })
        .collect();
    skills.sort_by_key(|skill| (skill.content.is_err(), skill.name.to_lowercase()));
    skills
}

fn scan(dir: &Path, scope: &'static str, plugin: Option<&str>) -> Vec<Skill> {
    subfolders(dir)
        .iter()
        .filter_map(|folder| skill_in(folder, scope, plugin))
        .collect()
}

/// Inclui links simbólicos, até os quebrados, que `skill_in` indica como inválidos.
/// Pastas ocultas são de uso interno do Claude, e `synced` é a das skills da conta.
fn subfolders(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            !name.starts_with('.') && !name.eq_ignore_ascii_case("synced")
        })
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() || is_broken_link(path))
        .collect()
}

fn is_broken_link(path: &Path) -> bool {
    path.is_symlink() && !path.exists()
}

/// `None` se a pasta não é de uma skill.
fn skill_in(folder: &Path, scope: &'static str, plugin: Option<&str>) -> Option<Skill> {
    let path = folder.join("SKILL.md");
    if !path.is_symlink() && !path.exists() && !is_broken_link(folder) {
        return None;
    }
    let default_name = clean(&folder.file_name().unwrap_or_default().to_string_lossy());
    let (name, content) = match read_start(&path).and_then(|text| parse_header(&text)) {
        Ok((name, description)) => (name.unwrap_or(default_name), Ok(description)),
        Err(reason) => (default_name, Err(reason)),
    };
    Some(Skill {
        name,
        scope,
        plugin: plugin.map(str::to_owned),
        content,
        path,
    })
}

fn read_start(path: &Path) -> Result<String, String> {
    let data = fs::metadata(path).map_err(|error| format!("não foi possível ler: {error}"))?;
    // Abrir um FIFO bloquearia a leitura para sempre.
    if !data.is_file() {
        return Err("não é um arquivo comum".into());
    }
    let mut content = Vec::new();
    File::open(path)
        .and_then(|file| file.take(READ_LIMIT).read_to_end(&mut content))
        .map_err(|error| format!("não foi possível ler: {error}"))?;
    Ok(String::from_utf8_lossy(&content).into_owned())
}

/// Lê `name` e `description` do cabeçalho. Sem descrição, vale a primeira linha do
/// texto, como no Claude.
// ponytail: cobre só o YAML que aparece em cabeçalhos de skills; usar uma biblioteca
// se surgirem âncoras, tipos ou chaves entre aspas.
fn parse_header(text: &str) -> Result<(Option<String>, String), String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return Err("sem cabeçalho".into());
    }
    let lines: Vec<&str> = lines.collect();
    let end = lines
        .iter()
        .position(|line| line.trim_end() == "---")
        .ok_or("cabeçalho sem fim")?;
    let (header, body) = (&lines[..end], &lines[end + 1..]);

    let name = field(header, "name")?;
    let description = field(header, "description")?.unwrap_or_else(|| {
        let line = body.iter().find(|line| !line.trim().is_empty());
        clean(line.unwrap_or(&""))
    });
    Ok((name, description))
}

fn field(header: &[&str], key: &str) -> Result<Option<String>, String> {
    let start = header.iter().enumerate().find_map(|(index, line)| {
        let value = line.strip_prefix(key)?.trim_start().strip_prefix(':')?;
        (value.is_empty() || value.starts_with([' ', '\t'])).then_some((index, value.trim()))
    });
    let Some((index, first)) = start else {
        return Ok(None);
    };
    let continuation = header[index + 1..]
        .iter()
        .take_while(|line| line.trim().is_empty() || line.starts_with([' ', '\t']))
        .map(|line| line.trim());

    let value = if first.starts_with(['>', '|']) {
        continuation.collect::<Vec<_>>().join(" ")
    } else {
        let lines: Vec<&str> = iter::once(first).chain(continuation).collect();
        scalar(&lines).ok_or_else(|| format!("aspas sem fim em “{key}”"))?
    };
    Ok(Some(clean(&value)).filter(|value| !value.is_empty()))
}

/// Valor simples ou entre aspas, em uma ou mais linhas. `None` se faltam as aspas finais.
fn scalar(lines: &[&str]) -> Option<String> {
    let text = lines.join(" ");
    let text = text.trim_start();
    if let Some(quoted) = text.strip_prefix('"') {
        return double_quoted(quoted);
    }
    if let Some(quoted) = text.strip_prefix('\'') {
        return single_quoted(quoted);
    }
    let plain: Vec<&str> = lines.iter().map(|line| without_comment(line)).collect();
    let plain = plain.join(" ");
    Some(match plain.trim() {
        "~" | "null" => String::new(),
        value => value.to_owned(),
    })
}

fn without_comment(line: &str) -> &str {
    if line.starts_with('#') {
        return "";
    }
    line.split(" #").next().unwrap_or_default()
}

fn single_quoted(text: &str) -> Option<String> {
    let mut value = String::new();
    let mut chars = text.chars().peekable();
    loop {
        match chars.next()? {
            '\'' if chars.next_if_eq(&'\'').is_none() => return Some(value),
            char => value.push(char),
        }
    }
}

fn double_quoted(text: &str) -> Option<String> {
    let mut value = String::new();
    let mut chars = text.chars();
    loop {
        match chars.next()? {
            '"' => return Some(value),
            '\\' => value.push(escaped(&mut chars)?),
            char => value.push(char),
        }
    }
}

fn escaped(chars: &mut std::str::Chars) -> Option<char> {
    let digits = match chars.next()? {
        'n' | 't' | 'r' => return Some(' '),
        'x' => 2,
        'u' => 4,
        'U' => 8,
        other => return Some(other),
    };
    let code: String = chars.take(digits).collect();
    let char = u32::from_str_radix(&code, 16).ok().and_then(char::from_u32);
    Some(char.unwrap_or(char::REPLACEMENT_CHARACTER))
}

/// Uma linha só, sem caracteres de controle.
pub fn clean(text: &str) -> String {
    text.split(|char: char| char.is_whitespace() || char.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir = env::temp_dir().join(format!("surubash-{name}-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Self(fs::canonicalize(dir).unwrap())
        }

        fn write(&self, path: &str, content: &str) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }

        fn skill(&self, folder: &str, name: &str) {
            let content = format!("---\nname: {name}\ndescription: Faz {name}\n---\n");
            self.write(&format!("{folder}/SKILL.md"), &content);
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn header(text: &str) -> (Option<String>, String) {
        parse_header(&format!("---\n{text}\n---\n\nPrimeira linha\nSegunda")).unwrap()
    }

    fn description(text: &str) -> String {
        header(&format!("name: a\n{text}\nlicense: MIT")).1
    }

    fn names(skills: &[Skill]) -> Vec<(&str, &str)> {
        skills
            .iter()
            .map(|skill| (skill.name.as_str(), skill.scope))
            .collect()
    }

    #[test]
    fn le_os_formatos_de_descricao() {
        let cases = [
            ("description: Usa a: b e c#d # nota", "Usa a: b e c#d"),
            ("description: uma\n  duas\n\n  três", "uma duas três"),
            ("description: >\n  uma\n  duas # três", "uma duas # três"),
            ("description: >-\n  uma\n\n  duas", "uma duas"),
            ("description: |2+\n  uma: x\n  - duas", "uma: x - duas"),
            (
                r#"description: "a \"b\" \u00e9\n# c" # nota"#,
                "a \"b\" é # c",
            ),
            ("description: 'd''água: # x'", "d'água: # x"),
            ("description:\n  \"uma\n  duas\"", "uma duas"),
            ("description:\n  uma\n  duas", "uma duas"),
            (
                "description: <b>&amp;</b>\u{7}\u{1b}[31m",
                "<b>&amp;</b> [31m",
            ),
            ("description:", "Primeira linha"),
            ("description: ~", "Primeira linha"),
            (
                "descriptions: outra\nmeta:\n  description: x",
                "Primeira linha",
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(description(text), expected, "{text}");
        }
        assert_eq!(header("description: x").0, None);
        assert_eq!(header("name: \"com aspas\"").0.unwrap(), "com aspas");
        let windows = "\u{feff}---\r\nname: a\r\ndescription: >\r\n  b\r\n  c\r\n---\r\n";
        assert_eq!(
            parse_header(windows).unwrap(),
            (Some("a".into()), "b c".into())
        );
    }

    #[test]
    fn recusa_cabecalho_invalido() {
        let cases = [
            "",
            "# Título\n---\nname: a\n---\n",
            "---\nname: a\n",
            "---\nname: \"a\n---\n",
            "---\nname: a\ndescription: 'b\n---\n",
        ];
        for text in cases {
            assert!(parse_header(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn le_skills_pessoais_e_da_conta_apesar_das_invalidas() {
        let folder = Folder::new("pessoais");
        folder.skill("fora/alvo", "ligada");
        folder.skill("skills/boa", "boa");
        folder.skill("skills/synced/uma-conta/docs", "docs");
        folder.skill("skills/.trash/apagada", "apagada");
        folder.write("skills/sem-cabecalho/SKILL.md", "texto");
        folder.write("skills/binaria/SKILL.md", "\0\0\0");
        folder.write("skills/sem-skill/README.md", "texto");
        folder.write("skills/arquivo-solto.md", "texto");
        fs::create_dir_all(folder.0.join("skills/pasta/SKILL.md")).unwrap();
        let enormous = format!("---\nname: enorme\n---\n{}", "x".repeat(3_000_000));
        folder.write("skills/enorme/SKILL.md", &enormous);
        let endless = format!("---\nname: {}\n---\n", "x".repeat(3_000_000));
        folder.write("skills/sem-fim/SKILL.md", &endless);
        let skills = folder.0.join("skills");
        symlink(folder.0.join("fora/alvo"), skills.join("ligada")).unwrap();
        symlink(folder.0.join("fora/alvo"), skills.join("repetida")).unwrap();
        symlink(folder.0.join("nada"), skills.join("quebrada")).unwrap();
        symlink(&skills, skills.join("ciclo")).unwrap();
        let fifo = skills.join("fifo");
        fs::create_dir(&fifo).unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(fifo.join("SKILL.md"))
            .status();
        assert!(made.unwrap().success());

        let found = merge([local(&folder.0, &folder.0, None)]);
        let (valid, invalid): (Vec<_>, Vec<_>) =
            found.into_iter().partition(|skill| skill.content.is_ok());
        assert_eq!(
            names(&valid),
            [
                ("boa", "pessoal"),
                ("docs", "conta"),
                ("enorme", "pessoal"),
                ("ligada", "pessoal"),
            ]
        );
        assert_eq!(valid[0].content.as_deref(), Ok("Faz boa"));
        let invalid: Vec<&str> = invalid.iter().map(|skill| skill.name.as_str()).collect();
        let expected = [
            "binaria",
            "fifo",
            "pasta",
            "quebrada",
            "sem-cabecalho",
            "sem-fim",
        ];
        assert_eq!(invalid, expected);
    }

    #[test]
    fn procura_skills_de_projeto_ate_a_raiz_do_repositorio() {
        let folder = Folder::new("projeto");
        for (path, name) in [
            ("", "home"),
            ("casa/", "acima"),
            ("casa/repo/", "raiz"),
            ("casa/repo/a/b/", "atual"),
            ("casa/repo/a/b/c/", "abaixo"),
        ] {
            folder.skill(&format!("{path}.claude/skills/{name}"), name);
        }
        let config = folder.0.join("config");
        let inside = folder.0.join("casa/repo/a/b");
        let search = |home: &Path| merge([local(&config, home, Some(&inside))]);
        let project = |names: &[&'static str]| -> Vec<(&str, &str)> {
            names.iter().map(|name| (*name, "projeto")).collect()
        };

        let outside = search(&folder.0);
        assert_eq!(names(&outside), project(&["acima", "atual", "raiz"]));

        // Como em um worktree, em que `.git` é um arquivo.
        folder.write("casa/repo/.git", "gitdir: x");
        assert_eq!(names(&search(&folder.0)), project(&["atual", "raiz"]));
        assert_eq!(names(&search(&inside)), []);
        assert_eq!(local(&config, &folder.0, None), []);
    }

    #[test]
    fn le_plugins_e_as_skills_deles() {
        let folder = Folder::new("plugins");
        folder.skill("padrao/skills/um", "um");
        folder.skill("padrao/extra/dois", "dois");
        folder.skill("padrao/avulsa", "tres");
        folder.skill("padrao/outra-ferramenta/skills/x", "alheia");
        folder.skill("fora/x", "fora");
        folder.write(
            "padrao/.claude-plugin/plugin.json",
            r#"{"name": "padrao", "skills": ["./extra/", "./avulsa", "../fora", "./nada"]}"#,
        );
        folder.skill("raiz", "na-raiz");
        folder.skill("cache/skills/velha", "velha");

        let dir = folder.0.display();
        let json = format!(
            r#"[
              {{"id": "raiz@mk", "version": "unknown", "scope": "synced", "enabled": true,
                "installPath": "{dir}/raiz", "notes": ["aviso"], "summary": "resumo"}},
              {{"id": "padrao@mk", "version": "1.0", "scope": "project", "enabled": false,
                "installPath": "{dir}/padrao", "projectPath": "/p", "novo": {{}}}},
              {{"id": "padrao@mk", "version": "1.0", "folderVersion": "1.1", "scope": "user",
                "enabled": true, "installPath": "{dir}/cache",
                "readFromFolder": "{dir}/padrao"}},
              {{"id": "vazio@mk", "scope": "local", "enabled": true, "installPath": ""}},
              {{"id": "embutido@builtin", "scope": "managed", "enabled": true}}
            ]"#
        );
        let plugins = parse_plugins(json.as_bytes()).unwrap();
        let summary: Vec<_> = plugins
            .iter()
            .map(|item| (item.name(), item.version(), item.scope(), item.status()))
            .collect();
        assert_eq!(
            summary,
            [
                ("embutido", None, "gerenciado", "ativo"),
                ("padrao", Some("1.0"), "projeto", "inativo"),
                ("padrao", Some("1.1"), "pessoal", "ativo"),
                ("raiz", None, "conta", "ativo"),
                ("vazio", None, "local", "ativo"),
            ]
        );
        assert_eq!(plugins[3].details(), "aviso");

        let skills = merge([from_plugins(&plugins)]);
        let found: Vec<_> = skills
            .iter()
            .map(|skill| (skill.name.as_str(), skill.plugin.as_deref().unwrap()))
            .collect();
        assert_eq!(
            found,
            [
                ("dois", "padrao (ativo)"),
                ("na-raiz", "raiz (ativo)"),
                ("tres", "padrao (ativo)"),
                ("um", "padrao (ativo)"),
            ]
        );
        assert!(skills.iter().all(|skill| skill.scope == "plugin"));
    }

    #[test]
    fn recusa_lista_de_plugins_em_outro_formato() {
        for json in ["", "erro", "{}", r#"[{"id": 1}]"#] {
            assert!(parse_plugins(json.as_bytes()).is_err(), "{json}");
        }
        assert!(parse_plugins(b"[]").unwrap().is_empty());
    }
}
