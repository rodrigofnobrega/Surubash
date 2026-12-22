//! Ordem da barra lateral: terminais soltos e grupos, em um só nível.

use std::mem;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Item {
    Terminal(String),
    Group(Group),
}

/// Guarda só identificadores de terminais, então não há como pôr um grupo em outro.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default)]
    pub terminals: Vec<String>,
}

/// Inclui os terminais de `State::lost`, que não aparecem na barra lateral, para que
/// voltem ao mesmo grupo e à mesma posição.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Layout(Vec<Item>);

/// Destino de um terminal ou grupo. `Before` e `After` recebem um terminal, que pode
/// estar em um grupo, ou um grupo.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    End,
    Into(String),
    Before(String),
    After(String),
}

impl Item {
    fn id(&self) -> &str {
        match self {
            Self::Terminal(id) => id,
            Self::Group(group) => &group.id,
        }
    }

    fn contains(&self, terminal: &str) -> bool {
        matches!(self, Self::Group(group) if group.terminals.iter().any(|id| id == terminal))
    }
}

impl Layout {
    pub fn groups(&self) -> impl Iterator<Item = &Group> {
        self.0.iter().filter_map(|item| match item {
            Item::Group(group) => Some(group),
            Item::Terminal(_) => None,
        })
    }

    pub fn has_no_groups(&self) -> bool {
        self.groups().next().is_none()
    }

    pub fn group(&self, id: &str) -> Option<&Group> {
        self.groups().find(|group| group.id == id)
    }

    pub fn group_mut(&mut self, id: &str) -> Option<&mut Group> {
        self.0.iter_mut().find_map(|item| match item {
            Item::Group(group) if group.id == id => Some(group),
            _ => None,
        })
    }

    pub fn group_of(&self, terminal: &str) -> Option<&Group> {
        self.groups()
            .find(|group| group.terminals.iter().any(|id| id == terminal))
    }

    /// Identificadores de grupos e terminais, de cima para baixo.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.0.iter().flat_map(|item| {
            let inside: &[String] = match item {
                Item::Group(group) => &group.terminals,
                Item::Terminal(_) => &[],
            };
            [item.id()]
                .into_iter()
                .chain(inside.iter().map(String::as_str))
        })
    }

    /// Descarta o que não está em `known` e põe no fim o que falta.
    pub fn complete<'a>(&mut self, known: impl Iterator<Item = &'a str>) {
        let mut missing: Vec<&str> = known.collect();
        let mut keep = |id: &String| {
            let index = missing.iter().position(|other| other == id);
            index.map(|index| missing.remove(index)).is_some()
        };
        self.0.retain_mut(|item| match item {
            Item::Terminal(id) => keep(id),
            Item::Group(group) => {
                group.terminals.retain(&mut keep);
                true
            }
        });
        let missing = missing.into_iter().map(|id| Item::Terminal(id.to_owned()));
        self.0.extend(missing);
    }

    /// Falha, sem mudar nada, se o destino não existe ou se poria um grupo em outro.
    pub fn insert(&mut self, item: Item, place: &Place) -> bool {
        let (anchor, offset) = match (place, &item) {
            (Place::End, _) => {
                self.0.push(item);
                return true;
            }
            (Place::Into(group), Item::Terminal(id)) => {
                let Some(group) = self.group_mut(group) else {
                    return false;
                };
                group.terminals.push(id.clone());
                return true;
            }
            (Place::Into(_), Item::Group(_)) => return false,
            (Place::Before(anchor), _) => (anchor, 0),
            (Place::After(anchor), _) => (anchor, 1),
        };
        let is_anchor = |item: &Item| item.id() == anchor || item.contains(anchor);
        let Some(index) = self.0.iter().position(is_anchor) else {
            return false;
        };
        if let (Item::Terminal(id), Item::Group(group)) = (&item, &mut self.0[index])
            && let Some(index) = group.terminals.iter().position(|other| other == anchor)
        {
            group.terminals.insert(index + offset, id.clone());
            return true;
        }
        self.0.insert(index + offset, item);
        true
    }

    /// Sem efeito se o destino deixou de existir ou fica dentro do próprio grupo.
    pub fn relocate(&mut self, id: &str, place: &Place) -> bool {
        let mut next = self.clone();
        let moved = next.take(id).is_some_and(|item| next.insert(item, place));
        if moved {
            *self = next;
        }
        moved
    }

    fn take(&mut self, id: &str) -> Option<Item> {
        if let Some(index) = self.0.iter().position(|item| item.id() == id) {
            return Some(self.0.remove(index));
        }
        let group = self.group_of(id)?.id.clone();
        self.group_mut(&group)?
            .terminals
            .retain(|other| other != id);
        Some(Item::Terminal(id.to_owned()))
    }

    pub fn remove_terminal(&mut self, id: &str) {
        self.take(id);
    }

    /// O que ainda estiver no grupo fica solto no lugar dele.
    pub fn remove_group(&mut self, id: &str) {
        let Some(index) = self.0.iter().position(|item| item.id() == id) else {
            return;
        };
        let Item::Group(group) = &mut self.0[index] else {
            return;
        };
        let terminals = mem::take(&mut group.terminals);
        self.0
            .splice(index..=index, terminals.into_iter().map(Item::Terminal));
    }

    /// Destino ao andar uma posição. Um terminal entra nos grupos expandidos, sai deles
    /// e passa por cima dos recolhidos. `shown` diz se um terminal está na barra lateral.
    pub fn step(&self, id: &str, down: bool, shown: impl Fn(&str) -> bool) -> Option<Place> {
        let beside = |id: &str| match down {
            true => Place::After(id.to_owned()),
            false => Place::Before(id.to_owned()),
        };
        if let Some(group) = self.group_of(id) {
            let inside = group.terminals.iter().map(String::as_str);
            let next = neighbor(inside.filter(|id| shown(id)), id, down);
            return Some(beside(next.unwrap_or(&group.id)));
        }
        let items = self.0.iter().filter(|item| match item {
            Item::Terminal(id) => shown(id),
            Item::Group(_) => true,
        });
        let next = neighbor(items.map(Item::id), id, down)?;
        let Some(group) = self.group(next).filter(|group| !group.collapsed) else {
            return Some(beside(next));
        };
        if self.group(id).is_some() {
            return Some(beside(next));
        }
        let first = group.terminals.iter().find(|id| shown(id));
        Some(match first {
            Some(first) if down => Place::Before(first.clone()),
            _ => Place::Into(group.id.clone()),
        })
    }
}

fn neighbor<'a>(ids: impl Iterator<Item = &'a str>, id: &str, down: bool) -> Option<&'a str> {
    let ids: Vec<&str> = ids.collect();
    let index = ids.iter().position(|other| *other == id)?;
    let next = if down {
        index + 1
    } else {
        index.checked_sub(1)?
    };
    ids.get(next).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `a G[ b c ] H-[ ]`: `a` solto, `G` com dois terminais e `H` vazio e recolhido.
    fn layout(text: &str) -> Layout {
        let mut items = Vec::new();
        let mut open = false;
        for word in text.split(' ') {
            if let Some(name) = word.strip_suffix('[') {
                open = true;
                items.push(Item::Group(Group {
                    id: name.trim_end_matches('-').into(),
                    name: String::new(),
                    collapsed: name.ends_with('-'),
                    terminals: Vec::new(),
                }));
                continue;
            }
            match items.last_mut() {
                _ if word == "]" => open = false,
                Some(Item::Group(group)) if open => group.terminals.push(word.into()),
                _ => items.push(Item::Terminal(word.into())),
            }
        }
        Layout(items)
    }

    /// Aplica `place` e compara. `None` quer dizer que nada pode mudar.
    fn check(before: &str, id: &str, place: Place, after: Option<&str>) {
        let mut changed = layout(before);
        let moved = changed.relocate(id, &place);
        assert_eq!(moved, after.is_some(), "{id} {place:?}");
        assert_eq!(
            changed,
            layout(after.unwrap_or(before)),
            "{before}: {id} {place:?}"
        );
    }

    #[test]
    fn move_entre_grupos_para_fora_e_na_mesma_lista() {
        let start = "a G[ b c ] d H-[ ]";
        let before = |id: &str| Place::Before(id.into());
        let after = |id: &str| Place::After(id.into());
        let into = |id: &str| Place::Into(id.into());
        check(start, "a", into("G"), Some("G[ b c a ] d H-[ ]"));
        check(start, "b", into("H"), Some("a G[ c ] d H-[ b ]"));
        check(start, "b", after("G"), Some("a G[ c ] b d H-[ ]"));
        check(start, "b", before("a"), Some("b a G[ c ] d H-[ ]"));
        check(start, "b", after("c"), Some("a G[ c b ] d H-[ ]"));
        check(start, "d", before("c"), Some("a G[ b d c ] H-[ ]"));
        check(start, "a", Place::End, Some("G[ b c ] d H-[ ] a"));
    }

    #[test]
    fn grupo_nunca_entra_em_grupo() {
        let start = "a G[ b c ] H-[ d ]";
        check(start, "H", Place::Into("G".into()), None);
        check(
            start,
            "H",
            Place::Before("c".into()),
            Some("a H-[ d ] G[ b c ]"),
        );
        check(
            start,
            "G",
            Place::After("d".into()),
            Some("a H-[ d ] G[ b c ]"),
        );
        check(start, "G", Place::After("b".into()), None);
        let nested = r#"[{"group":{"id":"G","name":"","terminals":[{"group":{"id":"H"}}]}}]"#;
        assert!(serde_json::from_str::<Layout>(nested).is_err());
    }

    #[test]
    fn destino_invalido_nao_muda_nada() {
        let start = "a G[ b ]";
        check(start, "a", Place::Before("a".into()), None);
        check(start, "a", Place::After("sumiu".into()), None);
        check(start, "a", Place::Into("sumiu".into()), None);
        check(start, "sumiu", Place::End, None);
    }

    #[test]
    fn anda_uma_posicao_por_vez() {
        let walk = |start: &str, id: &str, down: bool, expected: &[&str]| {
            let mut now = layout(start);
            for step in expected {
                let place = now.step(id, down, |id| id != "perdido").unwrap();
                assert!(now.relocate(id, &place));
                assert_eq!(now, layout(step));
            }
            assert_eq!(now.step(id, down, |id| id != "perdido"), None);
        };
        let down = [
            "G[ a b perdido ] H[ perdido ] I-[ c ]",
            "G[ b a perdido ] H[ perdido ] I-[ c ]",
            "G[ b perdido ] a H[ perdido ] I-[ c ]",
            "G[ b perdido ] H[ perdido a ] I-[ c ]",
            "G[ b perdido ] H[ perdido ] a I-[ c ]",
            "G[ b perdido ] H[ perdido ] I-[ c ] a",
        ];
        walk("a G[ b perdido ] H[ perdido ] I-[ c ]", "a", true, &down);
        let up = [
            "G[ b perdido ] H[ perdido ] a I-[ c ]",
            "G[ b perdido ] H[ perdido a ] I-[ c ]",
            "G[ b perdido ] a H[ perdido ] I-[ c ]",
            "G[ b perdido a ] H[ perdido ] I-[ c ]",
            "G[ a b perdido ] H[ perdido ] I-[ c ]",
            "a G[ b perdido ] H[ perdido ] I-[ c ]",
        ];
        walk("G[ b perdido ] H[ perdido ] I-[ c ] a", "a", false, &up);
        walk("G[ a ] b", "G", true, &["b G[ a ]"]);
        walk("H[ b ] G[ a ]", "G", false, &["G[ a ] H[ b ]"]);
    }

    #[test]
    fn completa_com_os_que_faltam_e_descarta_o_resto() {
        let mut changed = layout("a fim G[ b fim a ] H[ ]");
        changed.complete(["perdido", "a", "b", "novo"].into_iter());
        assert_eq!(changed, layout("a G[ b ] H[ ] perdido novo"));
        let ids: Vec<_> = changed.ids().collect();
        assert_eq!(ids, ["a", "G", "b", "H", "perdido", "novo"]);
    }

    #[test]
    fn apagar_grupo_solta_o_que_restou_no_lugar_dele() {
        let mut changed = layout("a G[ b c ] d");
        changed.remove_group("G");
        assert_eq!(changed, layout("a b c d"));
    }
}
