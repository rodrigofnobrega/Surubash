use serde::{Deserialize, Serialize};
use serde_json::Value;

const DEFAULT: i32 = 100;
const STEP: i32 = 10;
const MIN: i32 = 50;
const MAX: i32 = 300;

/// Tamanho da letra dos terminais, em porcentagem da fonte do sistema. É inteiro para
/// que ir e voltar não acumule erro de arredondamento.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "Value")]
pub struct Zoom(i32);

impl Zoom {
    /// Um número positivo de passos aumenta a letra.
    pub fn step(self, steps: i32) -> Self {
        let percent = steps.saturating_mul(STEP).saturating_add(self.0);
        Self(percent.clamp(MIN, MAX))
    }

    pub fn scale(self) -> f64 {
        f64::from(self.0) / 100.0
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for Zoom {
    fn default() -> Self {
        Self(DEFAULT)
    }
}

/// Aceita qualquer valor: um tamanho inválido não pode tornar ilegível o arquivo que
/// também guarda os nomes e os grupos.
impl From<Value> for Zoom {
    fn from(value: Value) -> Self {
        let Some(percent) = value.as_f64() else {
            return Self::default();
        };
        let steps = (percent / f64::from(STEP)).round() as i32;
        Self(0).step(steps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passos_param_nos_limites_e_voltam_sem_erro() {
        let zoom = Zoom::default();
        assert_eq!(zoom.scale(), 1.0);
        assert_eq!(zoom.step(1).scale(), 1.1);
        assert_eq!(zoom.step(-1).scale(), 0.9);
        assert_eq!(zoom.step(i32::MAX).scale(), 3.0);
        assert_eq!(zoom.step(i32::MIN).scale(), 0.5);

        let up = (0..15).fold(zoom, |zoom, _| zoom.step(1));
        assert!((0..15).fold(up, |zoom, _| zoom.step(-1)).is_default());
    }
}
