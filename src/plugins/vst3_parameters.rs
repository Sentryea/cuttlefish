use serde::{Deserialize, Serialize};
use std::collections::HashSet;

// VST3 ParameterInfo::ParameterFlags; also needed on metadata-only platforms.
const READ_ONLY: i32 = 1 << 1;
const HIDDEN: i32 = 1 << 4;
pub(super) const MAX_PARAMETERS: usize = 16_384;

/// A description from one controller probe. Values refer to that fresh instance.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Parameter {
    pub id: u32,
    pub title: String,
    pub short_title: String,
    pub units: String,
    pub step_count: i32,
    pub default_normalized_value: f64,
    pub flags: i32,
    pub normalized_value: f64,
    pub plain_value: f64,
}

impl Parameter {
    pub fn writable(&self) -> bool {
        self.flags & (READ_ONLY | HIDDEN) == 0
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct ParameterValue {
    pub id: u32,
    pub normalized: f64,
}

/// Host-edited parameters for the enclosing effect class, keyed by VST3 ParamID.
/// An empty list leaves the processor's factory state untouched.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct ParameterSnapshot {
    pub parameters: Vec<ParameterValue>,
}

impl ParameterSnapshot {
    /// The registered override, or `None` to use the fresh instance's value.
    pub fn get(&self, id: u32) -> Option<f64> {
        self.parameters
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.normalized)
    }

    /// Apply an edit using the description from the exact class's probe.
    pub fn set(&mut self, parameter: &Parameter, normalized: f64) -> Result<(), String> {
        if !parameter.writable() {
            return Err(format!("VST3 parameter {} cannot be edited.", parameter.id));
        }
        validate_value(normalized)?;
        let steps = f64::from(parameter.step_count);
        let normalized = if steps > 0.0 {
            (normalized * steps).round() / steps
        } else {
            normalized
        };
        if let Some(p) = self.parameters.iter_mut().find(|p| p.id == parameter.id) {
            p.normalized = normalized;
        } else {
            if self.parameters.len() >= MAX_PARAMETERS {
                return Err("Too many saved VST3 parameters.".into());
            }
            self.parameters.push(ParameterValue {
                id: parameter.id,
                normalized,
            });
        }
        Ok(())
    }

    /// Validate a saved profile without loading native code or requiring the bundle.
    pub fn validate(&self) -> Result<(), String> {
        if self.parameters.len() > MAX_PARAMETERS {
            return Err("Too many saved VST3 parameters.".into());
        }
        let mut ids = HashSet::with_capacity(self.parameters.len());
        for p in &self.parameters {
            validate_value(p.normalized)?;
            if !ids.insert(p.id) {
                return Err(format!("Duplicate saved VST3 parameter {}.", p.id));
            }
        }
        Ok(())
    }
}

pub(super) fn validate_value(value: f64) -> Result<(), String> {
    if (0.0..=1.0).contains(&value) {
        Ok(())
    } else {
        Err("VST3 parameter values must be finite and within [0, 1].".into())
    }
}
