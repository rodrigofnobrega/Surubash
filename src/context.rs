//! Contexto usado por uma conversa do Claude. Ver "Contexto do Claude" no SPEC.md.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::skills::clean;

/// Percentual a partir do qual o uso ganha destaque.
const HIGH: u32 = 80;
const MAX_TEXT: usize = 200;

/// O que o Claude informou à última statusline.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Context {
    pub session: String,
    /// `None` até a primeira resposta da conversa e logo depois de compactar.
    pub reading: Option<Reading>,
    /// Leitura anterior à compactação. Uma statusline atrasada ainda pode trazê-la.
    stale: Option<Reading>,
    pub window: u64,
    pub model: String,
    pub folder: PathBuf,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    /// Calculado pelo Claude. Com a compactação automática ligada, o total é o limite
    /// dela, e não a janela inteira do modelo.
    pub percent: u32,
    pub tokens: u64,
    output: u64,
}

impl Reading {
    pub fn is_high(self) -> bool {
        self.percent >= HIGH
    }

    /// O percentual da mesma leitura muda se o limite da compactação mudar.
    fn is_same(self, other: Self) -> bool {
        (self.tokens, self.output) == (other.tokens, other.output)
    }
}

impl Context {
    /// `None` se o JSON não diz de que conversa é.
    pub fn parse(status: &Value) -> Option<Self> {
        let text = |path| {
            let text = status.pointer(path).and_then(Value::as_str);
            clean(text.unwrap_or_default())
                .chars()
                .take(MAX_TEXT)
                .collect()
        };
        let number = |path| status.pointer(path).and_then(Value::as_u64).unwrap_or(0);
        let folder = status.pointer("/workspace/current_dir")?.as_str()?;
        let percent = status.pointer("/context_window/used_percentage");
        let tokens = number("/context_window/total_input_tokens");
        // Sem resposta da API, os tokens vêm zerados, e o percentual, nulo.
        let percent = percent.and_then(Value::as_f64).filter(|_| tokens > 0);
        Some(Self {
            session: status.get("session_id")?.as_str()?.to_owned(),
            reading: percent.map(|percent| Reading {
                percent: percent.round() as u32,
                tokens,
                output: number("/context_window/total_output_tokens"),
            }),
            stale: None,
            window: number("/context_window/context_window_size"),
            model: text("/model/display_name"),
            folder: Path::new(folder).to_owned(),
            name: text("/session_name"),
        })
    }

    /// Completa uma leitura nova com o que já se sabia da mesma conversa.
    pub fn after(mut self, old: &Self) -> Self {
        let is_stale = |reading: Reading| old.stale.is_some_and(|stale| stale.is_same(reading));
        self.reading = self.reading.filter(|reading| !is_stale(*reading));
        self.stale = old.stale.filter(|_| self.reading.is_none());
        self
    }

    /// O valor anterior deixa de valer, e o novo só vem com a próxima resposta.
    pub fn compact(&mut self) {
        self.stale = self.reading.take().or(self.stale);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn status(tokens: u64, percent: Value) -> Context {
        let window = json!({
            "total_input_tokens": tokens,
            "total_output_tokens": 5,
            "context_window_size": 200_000,
            "used_percentage": percent,
        });
        Context::parse(&json!({
            "session_id": "a",
            "session_name": "nome\ncom\u{1b}[31m quebra",
            "model": {"display_name": "Opus"},
            "workspace": {"current_dir": "/tmp"},
            "context_window": window,
        }))
        .unwrap()
    }

    fn percent(context: &Context) -> Option<u32> {
        context.reading.map(|reading| reading.percent)
    }

    #[test]
    fn sem_resposta_nao_ha_leitura() {
        assert_eq!(status(0, Value::Null).reading, None);
        assert_eq!(status(0, json!(0)).reading, None);
        assert_eq!(status(10, Value::Null).reading, None);
        assert_eq!(percent(&status(10, json!(0))), Some(0));

        let context = status(1, json!(1));
        assert_eq!((context.window, &*context.model), (200_000, "Opus"));
        assert!(!context.name.chars().any(char::is_control));
        for invalid in [json!({}), json!([]), json!({"session_id": "a"})] {
            assert_eq!(Context::parse(&invalid), None);
        }
    }

    #[test]
    fn destaca_a_partir_de_80() {
        let is_high = |percent| status(1, percent).reading.unwrap().is_high();
        assert!(!is_high(json!(79)) && !is_high(json!(79.4)));
        assert!(is_high(json!(80)) && is_high(json!(120)));
    }

    #[test]
    fn a_leitura_anterior_a_compactacao_nao_volta() {
        let mut context = status(180_000, json!(90));
        context.compact();
        assert_eq!(percent(&context), None);
        context.compact();
        // Atrasada, com o mesmo percentual ou outro, antes e depois de vir uma nula.
        for late in [json!(90), json!(18), Value::Null, json!(90)] {
            context = status(180_000, late).after(&context);
            assert_eq!(percent(&context), None);
        }
        context = status(30_000, json!(15)).after(&context);
        assert_eq!(percent(&context), Some(15));
        context = status(180_000, json!(90)).after(&context);
        assert_eq!(percent(&context), Some(90));
    }
}
