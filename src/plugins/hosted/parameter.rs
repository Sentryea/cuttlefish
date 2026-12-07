use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub(crate) const MAX_PARAMS: usize = 16_384;
/// Min/max/default/current are native plain values. Only the snapshot is normalized.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Parameter {
    pub id: u32,
    pub name: String,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    pub value: f64,
    pub stepped: bool,
    pub writable: bool,
}
impl Parameter {
    pub fn normalized(&self) -> f64 {
        self.normalize(self.value)
    }
    fn normalize(&self, value: f64) -> f64 {
        if self.min == self.max {
            0.0
        } else {
            (value - self.min) / (self.max - self.min)
        }
    }
    pub(crate) fn edit_value(&self, normalized: f64) -> Result<f64, String> {
        validate_value(normalized)?;
        if !self.writable || self.min == self.max {
            return Err(format!("Parameter {} is read-only.", self.id));
        }
        let value = self.min + normalized * (self.max - self.min);
        Ok(if self.stepped { value.round() } else { value }.clamp(self.min, self.max))
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParameterValue {
    pub id: u32,
    pub normalized: f64,
}
#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParameterSnapshot {
    pub parameters: Vec<ParameterValue>,
}
impl ParameterSnapshot {
    pub fn get(&self, id: u32) -> Option<f64> {
        self.parameters
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.normalized)
    }
    pub fn set(&mut self, p: &Parameter, normalized: f64) -> Result<(), String> {
        let plain = p.edit_value(normalized)?;
        let normalized = if p.stepped {
            p.normalize(plain)
        } else {
            normalized
        };
        if let Some(edit) = self.parameters.iter_mut().find(|e| e.id == p.id) {
            edit.normalized = normalized;
        } else if self.parameters.len() < MAX_PARAMS {
            self.parameters.push(ParameterValue {
                id: p.id,
                normalized,
            });
        } else {
            return Err("Too many saved parameters.".into());
        }
        Ok(())
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.parameters.len() > MAX_PARAMS {
            return Err("Too many saved parameters.".into());
        }
        let mut ids = HashSet::new();
        for p in &self.parameters {
            validate_value(p.normalized)?;
            if !ids.insert(p.id) {
                return Err(format!("Duplicate parameter {}.", p.id));
            }
        }
        Ok(())
    }
}
fn validate_value(v: f64) -> Result<(), String> {
    if (0.0..=1.0).contains(&v) {
        Ok(())
    } else {
        Err("Expected a finite normalized parameter in [0, 1].".into())
    }
}
pub(crate) fn catalog(mut params: Vec<Parameter>) -> Result<Vec<Parameter>, String> {
    params.sort_by_key(|p| p.id);
    for (n, p) in params.iter().enumerate() {
        let range = p.min..=p.max;
        if !(p.max - p.min).is_finite()
            || !range.contains(&p.default)
            || !range.contains(&p.value)
            || (n > 0 && params[n - 1].id == p.id)
        {
            return Err(format!(
                "Invalid native parameter description for ID {}.",
                p.id
            ));
        }
    }
    Ok(params)
}
pub(crate) fn find(params: &[Parameter], id: u32) -> Result<&Parameter, String> {
    params
        .binary_search_by_key(&id, |p| p.id)
        .map(|i| &params[i])
        .map_err(|_| format!("Unknown native parameter {id}."))
}
/// Prepare each restored event once, before the mixer receives the instance.
pub(crate) fn restored(
    params: &[Parameter],
    state: &ParameterSnapshot,
) -> Result<Vec<(u32, f64)>, String> {
    let mut edits = Vec::with_capacity(params.len());
    for p in &state.parameters {
        edits.push((p.id, find(params, p.id)?.edit_value(p.normalized)?));
    }
    Ok(edits)
}
