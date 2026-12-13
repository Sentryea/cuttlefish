//! The graph belongs to a profile. Transport, the selected editor and OS devices
//! belong to the live session, so restoring a graph never rewinds those states.
use crate::model::{Model, Profile};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};

#[derive(Default)]
struct Steps {
    undo: VecDeque<Profile>,
    redo: Vec<Profile>,
}

#[derive(Default)]
pub(super) struct History(HashMap<u64, Steps>);

impl History {
    pub fn status(&self, id: u64) -> Value {
        let steps = self.0.get(&id);
        json!({"can_undo":steps.is_some_and(|s| !s.undo.is_empty()), "can_redo":steps.is_some_and(|s| !s.redo.is_empty())})
    }

    pub fn restore(&self, op: &str, id: u64, model: &mut Model) -> Result<(), String> {
        let steps = self.0.get(&id);
        let previous = if op == "history.undo" {
            steps
                .and_then(|s| s.undo.back())
                .ok_or("此方案没有可撤销的编辑。")?
        } else {
            steps
                .and_then(|s| s.redo.last())
                .ok_or("此方案没有可重做的编辑。")?
        };
        if model
            .profiles
            .iter()
            .any(|p| p.id != id && p.name == previous.name)
        {
            return Err("原名称已被另一个方案使用，请先为它改名。".into());
        }
        let current = model
            .profiles
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or("方案不存在。")?;
        if current.enabled && current.sample_rate != previous.sample_rate {
            return Err("请先停止方案，再撤销或重做采样率更改。".into());
        }
        if current.enabled && current.output_clock != previous.output_clock {
            return Err("停止方案后可调整主输出时钟。".into());
        }
        let running = current.enabled;
        *current = previous.clone();
        current.enabled = running;
        for device in &model.devices { current.refresh_virtual_io(device); }
        Ok(())
    }

    /// Called only after the candidate has been successfully written to disk.
    pub fn committed(&mut self, op: &str, before: &Model, after: &Model) {
        for old in &before.profiles {
            let Some(new) = after.profiles.iter().find(|p| p.id == old.id) else {
                self.0.remove(&old.id);
                continue;
            };
            // A device controls the width and validity of this graph's ports.
            if old.device_id != new.device_id
                || (op == "device.update" && old.out_channels != new.out_channels)
            {
                self.0.remove(&old.id);
                continue;
            }
            if old == new || matches!(op, "quit" | "profile.start" | "profile.stop" | "recording.start" | "recording.stop" | "device.update") {
                continue;
            }
            let steps = self.0.entry(old.id).or_default();
            match op {
                "history.undo" => {
                    steps.undo.pop_back();
                    steps.redo.push(old.clone());
                }
                "history.redo" => {
                    steps.redo.pop();
                    steps.undo.push_back(old.clone());
                }
                _ => {
                    if steps.undo.len() == 64 {
                        steps.undo.pop_front();
                    }
                    steps.undo.push_back(old.clone());
                    steps.redo.clear();
                }
            }
        }
    }
}
