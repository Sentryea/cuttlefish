use super::graph::{Graph, Links, Port};
use super::process;

pub(super) enum Route {
    System,
    Application(String),
    Bridge { node: String, read: bool },
}

impl Route {
    pub fn record(&self) -> bool {
        !matches!(self, Self::Bridge { read: false, .. })
    }

    fn peers(&self, graph: &Graph) -> Result<Vec<u32>, String> {
        match self {
            Self::System => Ok(vec![graph.sink()?.id]),
            Self::Application(app) => {
                let ids: Vec<_> = graph.app_nodes(app).iter().map(|n| n.id).collect();
                if ids.is_empty() {
                    Err(format!(
                        "请在 {app} 中播放音频，PipeWire 当前没有该应用的播放流。"
                    ))
                } else {
                    Ok(ids)
                }
            }
            Self::Bridge { node, .. } => graph
                .named(node)
                .map(|n| vec![n.id])
                .ok_or_else(|| format!("PipeWire 端点 {node} 已离线。")),
        }
    }

    /// Restrict all changes to ports on this one recorder/player. In particular,
    /// an app's pre-existing loudspeaker links never enter the diff.
    pub fn connect(&self, name: &str, channels: &[String]) -> Result<(), String> {
        let graph = Graph::read()?;
        let local = graph
            .named(name)
            .ok_or_else(|| format!("等待 PipeWire 节点 {name}。"))?;
        let record = self.record();
        let ports = graph.ports(local.id, !record);
        let local: Vec<_> = channels
            .iter()
            .map(|ch| {
                ports
                    .iter()
                    .copied()
                    .find(|p| &p.channel == ch)
                    .ok_or_else(|| format!("{name} 缺少 {ch} 端口。"))
            })
            .collect::<Result<_, _>>()?;
        let mut want = Links::new();
        for peer in self.peers(&graph)? {
            let other = graph.ports(peer, record);
            if !matches!(self, Self::Bridge { .. }) {
                if !capture_links(&other, &local, &mut want) {
                    return Err(format!("PipeWire 节点 {peer} 没有可监听的音频端口。"));
                }
                continue;
            }
            for port in &local {
                let remote = other
                    .iter()
                    .find(|p| p.channel == port.channel)
                    .ok_or_else(|| format!("PipeWire 节点 {peer} 缺少 {} 端口。", port.channel))?;
                want.insert(if record {
                    (remote.id, port.id)
                } else {
                    (port.id, remote.id)
                });
            }
        }
        let have: Links = graph
            .links
            .iter()
            .copied()
            .filter(|(out, input)| {
                local
                    .iter()
                    .any(|p| p.id == if record { *input } else { *out })
            })
            .collect();
        for &(out, input) in have.difference(&want) {
            process::run(
                "pw-link",
                &["--disconnect", &out.to_string(), &input.to_string()],
            )?;
        }
        for &(out, input) in want.difference(&have) {
            process::run("pw-link", &[&out.to_string(), &input.to_string()])?;
        }
        Ok(())
    }
}

fn capture_links(source: &[&Port], tap: &[&Port], links: &mut Links) -> bool {
    let before = links.len();
    // The recorder's five input planes also serve surround streams without
    // changing its format when another application stream appears.
    for (index, port) in source.iter().enumerate() {
        let inputs: &[usize] = match port.channel.as_str() {
            "LFE" | "LFE2" => &[],
            "MONO" => &[0, 1],
            _ if source.len() == 1 => &[0, 1],
            "FL" | "FLC" => &[0],
            "FR" | "FRC" => &[1],
            "FC" | "RC" => &[2],
            "RL" | "SL" => &[3],
            "RR" | "SR" => &[4],
            s if s.is_empty() || s == "UNK" || s.starts_with("AUX") => match index {
                0 => &[0],
                1 => &[1],
                _ => &[],
            },
            _ => &[],
        };
        for &input in inputs {
            links.insert((port.id, tap[input].id));
        }
    }
    before != links.len()
}
