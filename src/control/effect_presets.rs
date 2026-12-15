use super::{field, library, presets::effect};
use crate::model::{checked_name, Model};
use crate::profile::EffectKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

/// A named setting of one effect class, shared by every profile in this store.
/// It carries no node ID, width, bypass switch, placement, or cables.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct EffectPreset {
    pub name: String,
    kind: EffectKind,
}
const MAX_PRESETS: usize = 256;
pub fn valid(all: &[EffectPreset]) -> bool {
    let mut names = HashSet::new();
    all.len() <= MAX_PRESETS && all.iter().all(|p| checked_name(&p.name).is_ok() && p.kind.valid_width(2)
        && !matches!(p.kind, EffectKind::Analyzer(_) | EffectKind::Mix { .. }) && names.insert((library::describe(&p.kind).1, &p.name)))
}
pub fn list(all: &[EffectPreset]) -> Value {
    Value::Array(all.iter().map(|p| serde_json::json!({"plugin_id":library::describe(&p.kind).1,"name":p.name})).collect())
}
pub(super) fn edit(all: &mut Vec<EffectPreset>, model: &mut Model, op: &str, req: &Value, library: &library::Library) -> Result<(), String> {
    let id: u64 = field(req, "id")?;
    let profile = model.profiles.iter_mut().find(|p| p.id == id).ok_or("方案不存在。")?;
    let e = effect(profile, req)?;
    if matches!(e.kind, EffectKind::Mix { .. }) { return Err("混音总线不是效果节点。".into()); }
    let (target, class) = (e.id, library::describe(&e.kind).1);
    if matches!(e.kind, EffectKind::Analyzer(_)) { return Err("分析表没有可保存的效果参数。".into()); }
    let kind = if op == "effect.preset.factory" {
        match &e.kind {
            EffectKind::Vst3 { name, key, .. } => EffectKind::Vst3 { name:name.clone(), key:key.clone(), state: Default::default() },
            EffectKind::Hosted { name, key, .. } => EffectKind::Hosted { name:name.clone(), key:key.clone(), state:Default::default() },
            _ => library.effect(&class)?,
        }
    } else {
        let name = checked_name(field(req, "name")?)?;
        let found = all.iter().position(|p| p.name == name && library::describe(&p.kind).1 == class);
        match op {
            "effect.preset.save" => {
                if found.is_some() { return Err("此效果已有同名预设。".into()); }
                if all.len() >= MAX_PRESETS { return Err("效果预设数量已达上限。".into()); }
                all.push(EffectPreset { name: name.into(), kind: e.kind.clone() }); return Ok(());
            }
            "effect.preset.delete" => { all.remove(found.ok_or("找不到此效果预设。")?); return Ok(()); }
            "effect.preset.apply" => all[found.ok_or("找不到此效果预设。")?].kind.clone(),
            _ => return Err("未知的效果预设操作。".into()),
        }
    };
    if !kind.valid_width(e.channels) { return Err("此预设与节点通道不兼容。".into()); }
    profile.effects.iter_mut().find(|e| e.id == target).unwrap().kind = kind;
    Ok(())
}
