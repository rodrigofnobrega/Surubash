use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, io, mem};

use serde::{Deserialize, Serialize};

use crate::layout::Layout;
use crate::session;
use crate::zoom::Zoom;

const FILE: &str = "state.json";

/// Organização dos terminais. Só a janela grava este arquivo. Todo campo novo
/// precisa de valor padrão, para que os arquivos já gravados continuem legíveis.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// Na ordem da barra lateral.
    pub terminals: Vec<SavedTerminal>,
    /// Terminais que terminaram com a janela aberta sem que ninguém os encerrasse.
    /// São restaurados na próxima abertura.
    pub lost: Vec<SavedTerminal>,
    /// Grupos e posição de todos os terminais, inclusive os de `lost`. Sem grupos não
    /// é gravada, e vale a ordem das duas listas.
    #[serde(skip_serializing_if = "Layout::has_no_groups")]
    pub layout: Layout,
    #[serde(skip_serializing_if = "Zoom::is_default")]
    pub zoom: Zoom,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedTerminal {
    pub id: String,
    pub name: String,
}

impl State {
    /// Um arquivo ilegível é posto de lado, e o caminho da cópia vem no segundo valor.
    pub fn load(dir: &Path) -> (Self, Option<PathBuf>) {
        let path = dir.join(FILE);
        let content = match fs::read(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Default::default(),
            content => content.unwrap_or_default(),
        };
        if let Ok(state) = serde_json::from_slice(&content) {
            return (state, None);
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let copy = dir.join(format!(
            "{FILE}.ilegivel-{}",
            now.unwrap_or_default().as_millis()
        ));
        if let Err(error) = fs::rename(&path, &copy) {
            eprintln!("Não foi possível preservar {}: {error}", path.display());
            return Default::default();
        }
        (Self::default(), Some(copy))
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        session::write_private(&dir.join(FILE), &serde_json::to_vec_pretty(self)?)
    }

    /// Deixa em `terminals` as sessões vivas e as que precisam ser restauradas, e devolve
    /// as que terminaram por conta própria com o programa fechado.
    pub fn reconcile(
        &mut self,
        live: &[String],
        has_ended: impl Fn(&str) -> bool,
    ) -> Vec<SavedTerminal> {
        let known = mem::take(&mut self.lost)
            .into_iter()
            .chain(mem::take(&mut self.terminals));
        let (ended, terminals) =
            known.partition(|item| !live.contains(&item.id) && has_ended(&item.id));
        self.terminals = terminals;

        for id in live {
            if self.terminals.iter().any(|terminal| terminal.id == *id) {
                continue;
            }
            let name = default_name(self.terminals.iter().map(|terminal| &terminal.name));
            let id = id.clone();
            self.terminals.push(SavedTerminal { id, name });
        }
        let ids = self.terminals.iter().map(|terminal| terminal.id.as_str());
        self.layout.complete(ids);
        ended
    }
}

/// O primeiro "Terminal N" que ainda não está em uso.
pub fn default_name(used: impl IntoIterator<Item = impl AsRef<str>>) -> String {
    let used: Vec<_> = used.into_iter().collect();
    (1..)
        .map(|number| format!("Terminal {number}"))
        .find(|name| used.iter().all(|other| other.as_ref() != name))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn saved(items: &[(&str, &str)]) -> Vec<SavedTerminal> {
        let item = |&(id, name): &(&str, &str)| SavedTerminal {
            id: id.into(),
            name: name.into(),
        };
        items.iter().map(item).collect()
    }

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    #[test]
    fn mantem_nome_e_ordem_e_descarta_so_os_terminados() {
        let mut state = State {
            terminals: saved(&[("c", "api"), ("x", "fim"), ("a", "Terminal 1")]),
            lost: saved(&[("z", "antigo")]),
            ..State::default()
        };
        // Uma sessão viva vale mais do que a marca de fim.
        let ended = state.reconcile(&ids(&["a", "b"]), |id| ["x", "a"].contains(&id));
        assert_eq!(ended, saved(&[("x", "fim")]));
        let expected = [
            ("z", "antigo"),
            ("c", "api"),
            ("a", "Terminal 1"),
            ("b", "Terminal 2"),
        ];
        assert_eq!(state.terminals, saved(&expected));
        assert!(state.lost.is_empty());
    }

    #[test]
    fn sem_servidor_todos_voltam_menos_os_terminados() {
        let mut state = State {
            terminals: saved(&[("a", "api"), ("b", "web")]),
            lost: saved(&[("z", "antigo")]),
            ..State::default()
        };
        let ended = state.reconcile(&[], |id| id == "b");
        assert_eq!(ended, saved(&[("b", "web")]));
        assert_eq!(state.terminals, saved(&[("z", "antigo"), ("a", "api")]));
        assert!(state.lost.is_empty());
    }

    #[test]
    fn le_o_que_gravou_e_poe_de_lado_o_ilegivel() {
        let dir = std::env::temp_dir().join(format!("surubash-test-state-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        assert_eq!(State::load(&dir), (State::default(), None));

        let state = State {
            terminals: saved(&[("a", "nome \"livre\" ção")]),
            lost: saved(&[("b", "web")]),
            ..State::default()
        };
        state.save(&dir).unwrap();
        assert_eq!(State::load(&dir), (state, None));
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        let other_version = r#"{"groups":[1],"terminals":[{"id":"a","name":"x","folder":"/"}]}"#;
        fs::write(&path, other_version).unwrap();
        assert_eq!(State::load(&dir).0.terminals, saved(&[("a", "x")]));

        for content in ["", "{\"terminals\": [", "[1]", "\0\0"] {
            fs::write(&path, content).unwrap();
            let (state, copy) = State::load(&dir);
            assert_eq!(state, State::default());
            assert_eq!(fs::read_to_string(copy.unwrap()).unwrap(), content);
            assert!(!path.exists());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// Arquivo real, gravado pela versão anterior aos grupos.
    const WITHOUT_GROUPS: &str = r#"{
  "terminals": [
    {
      "id": "f2576f02-903d-4988-84ef-51fb6c1e48ca",
      "name": "contador"
    },
    {
      "id": "756c727b-a721-4c8c-a1ce-ff4a40fc00e2",
      "name": "Terminal 1"
    }
  ],
  "lost": []
}"#;

    #[test]
    fn arquivo_sem_grupos_continua_legivel_e_igual() {
        let mut state: State = serde_json::from_str(WITHOUT_GROUPS).unwrap();
        let live: Vec<_> = state.terminals.iter().map(|item| item.id.clone()).collect();
        assert!(state.reconcile(&live, |_| false).is_empty());
        assert_eq!(state.layout.ids().collect::<Vec<_>>(), live);
        let written = serde_json::to_string_pretty(&state).unwrap();
        assert_eq!(written, WITHOUT_GROUPS);
    }

    const WITH_GROUPS: &str = r#"{
        "terminals": [{"id":"a","name":"A"},{"id":"b","name":"B"},{"id":"c","name":"C"}],
        "layout": [
            {"terminal":"a"},
            {"group":{"id":"G","name":"api","collapsed":true,"terminals":["b"]}},
            {"group":{"id":"H","name":"vazio"}},
            {"terminal":"c"}
        ]
    }"#;

    fn order(state: &State) -> Vec<&str> {
        state.layout.ids().collect()
    }

    #[test]
    fn grupos_e_posicoes_sobrevivem_a_perda_do_servidor() {
        let mut state: State = serde_json::from_str(WITH_GROUPS).unwrap();
        let layout = state.layout.clone();
        assert!(state.reconcile(&[], |_| false).is_empty());
        assert_eq!(state.layout, layout);

        // Perdidos com a janela aberta, em que depois surgiu outro terminal.
        state.lost = mem::take(&mut state.terminals);
        state.terminals = saved(&[("n", "Terminal 1")]);
        let written = serde_json::to_string(&state).unwrap();
        let mut state: State = serde_json::from_str(&written).unwrap();
        state.reconcile(&ids(&["n"]), |_| false);
        assert!(state.lost.is_empty());
        assert_eq!(order(&state), ["a", "G", "b", "H", "c", "n"]);
        assert_eq!(state.layout.group_of("b").unwrap().name, "api");
        assert!(state.layout.group("G").unwrap().collapsed);
    }

    #[test]
    fn grupo_continua_quando_o_ultimo_terminal_termina() {
        let mut state: State = serde_json::from_str(WITH_GROUPS).unwrap();
        let ended = state.reconcile(&ids(&["a", "c"]), |id| id == "b");
        assert_eq!(ended, saved(&[("b", "B")]));
        assert_eq!(order(&state), ["a", "G", "H", "c"]);
    }

    #[test]
    fn tamanho_da_letra_invalido_nao_descarta_a_organizacao() {
        let default = Zoom::default();
        let cases = [
            ("120", default.step(2)),
            ("120.4", default.step(2)),
            ("0", default.step(-5)),
            ("-1e300", default.step(-5)),
            ("99999999999999999999", default.step(20)),
            // É assim que o serde_json grava NaN e infinito.
            ("null", default),
            ("\"NaN\"", default),
            ("{\"a\":[1]}", default),
        ];
        for (value, zoom) in cases {
            let content = format!(r#"{{"terminals":[{{"id":"a","name":"x"}}],"zoom":{value}}}"#);
            let state: State = serde_json::from_str(&content).unwrap();
            assert_eq!(state.terminals, saved(&[("a", "x")]));
            assert_eq!(state.zoom, zoom, "{value}");
            let written = serde_json::to_string(&state).unwrap();
            assert_eq!(written.contains("zoom"), !zoom.is_default());
            assert_eq!(serde_json::from_str::<State>(&written).unwrap(), state);
        }
    }

    #[test]
    fn nome_padrao_nao_repete() {
        assert_eq!(
            default_name(["Terminal 1", "api", "Terminal 3"]),
            "Terminal 2"
        );
    }
}
