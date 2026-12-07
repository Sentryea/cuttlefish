use super::{process, Application};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub(super) type Links = BTreeSet<(u32, u32)>;

pub(super) struct Graph {
    pub nodes: Vec<Node>,
    ports: Vec<Port>,
    pub links: Links,
    default_sink: Option<String>,
}

pub(super) struct Node {
    pub id: u32,
    pub name: String,
    pub class: String,
    pub owner: Option<String>,
    app: Option<(String, String)>,
}

pub(super) struct Port {
    pub id: u32,
    node: u32,
    index: u32,
    pub channel: String,
    output: bool,
}

fn number(v: &Value) -> Option<u32> {
    v.as_u64()
        .and_then(|n| n.try_into().ok())
        .or_else(|| v.as_str()?.parse().ok())
}

impl Graph {
    pub fn read() -> Result<Self, String> {
        let objects: Vec<Value> = serde_json::from_slice(&process::run("pw-dump", &[])?)
            .map_err(|e| format!("pw-dump JSON: {e}"))?;
        let mut graph = Self {
            nodes: Vec::new(),
            ports: Vec::new(),
            links: Links::new(),
            default_sink: None,
        };
        let clients: HashMap<_, _> = objects
            .iter()
            .filter(|o| o["type"] == "PipeWire:Interface:Client")
            .filter_map(|o| Some((number(&o["id"])?, &o["info"]["props"])))
            .collect();
        for object in &objects {
            let Some(id) = number(&object["id"]) else {
                continue;
            };
            let info = &object["info"];
            let props = &info["props"];
            match object["type"].as_str() {
                Some("PipeWire:Interface:Node") if info["state"] != "error" => {
                    let name = props["node.name"].as_str().unwrap_or("");
                    let class = props["media.class"].as_str().unwrap_or("");
                    let client = number(&props["client.id"])
                        .and_then(|id| clients.get(&id))
                        .copied();
                    let prop = |key: &str| {
                        props[key]
                            .as_str()
                            .or_else(|| client?[key].as_str())
                            .filter(|s| !s.is_empty())
                    };
                    let app =
                        if class == "Stream/Output/Audio" && !name.starts_with("io.soundrouter.") {
                            prop("application.id")
                                .or_else(|| prop("application.process.binary"))
                                .or_else(|| prop("application.name"))
                                .or_else(|| prop("node.name"))
                                .map(|key| {
                                    (
                                        key.to_owned(),
                                        prop("application.name").unwrap_or(key).to_owned(),
                                    )
                                })
                        } else {
                            None
                        };
                    graph.nodes.push(Node {
                        id,
                        name: name.to_owned(),
                        class: class.to_owned(),
                        app,
                        owner: props["cuttlefish.owner"].as_str().map(str::to_owned),
                    });
                }
                Some("PipeWire:Interface:Port") => {
                    let Some(node) = number(&props["node.id"]) else {
                        continue;
                    };
                    let output = match props["port.direction"]
                        .as_str()
                        .or(info["direction"].as_str())
                    {
                        Some("out" | "output") => true,
                        Some("in" | "input") => false,
                        _ => continue,
                    };
                    // Audio adapters can also expose MIDI/control ports with no PCM samples.
                    if props["port.control"] == true || props["port.control"] == "true" {
                        continue;
                    }
                    graph.ports.push(Port {
                        id,
                        node,
                        output,
                        index: number(&props["port.id"]).unwrap_or(id),
                        channel: props["audio.channel"].as_str().unwrap_or("").to_owned(),
                    });
                }
                Some("PipeWire:Interface:Link")
                    if !matches!(info["state"].as_str(), Some("error" | "unlinked")) =>
                {
                    if let (Some(out), Some(input)) = (
                        number(&info["output-port-id"]),
                        number(&info["input-port-id"]),
                    ) {
                        graph.links.insert((out, input));
                    }
                }
                Some("PipeWire:Interface:Metadata")
                    if object["props"]["metadata.name"] == "default" =>
                {
                    if let Some(entry) = object["metadata"].as_array().and_then(|entries| {
                        entries.iter().find(|e| {
                            number(&e["subject"]) == Some(0) && e["key"] == "default.audio.sink"
                        })
                    }) {
                        let value = &entry["value"];
                        let decoded = value
                            .as_str()
                            .and_then(|s| serde_json::from_str::<Value>(s).ok());
                        graph.default_sink = decoded.as_ref().unwrap_or(value)["name"]
                            .as_str()
                            .map(str::to_owned);
                    }
                }
                _ => {}
            }
        }
        graph.ports.sort_by_key(|p| (p.index, p.id));
        Ok(graph)
    }

    pub fn named(&self, name: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.name == name)
    }

    pub fn ports(&self, node: u32, output: bool) -> Vec<&Port> {
        self.ports
            .iter()
            .filter(|p| p.node == node && p.output == output)
            .collect()
    }

    pub fn sink(&self) -> Result<&Node, String> {
        self.default_sink
            .as_deref()
            .and_then(|name| self.named(name))
            .filter(|n| n.class == "Audio/Sink")
            .ok_or_else(|| "PipeWire 没有可监听的默认输出。请在会话管理器中选择播放设备。".into())
    }

    pub fn applications(&self) -> Vec<Application> {
        let apps: BTreeMap<_, _> = self
            .nodes
            .iter()
            .filter_map(|n| n.app.as_ref().map(|(id, name)| (id, name)))
            .collect();
        let mut list: Vec<_> = apps
            .into_iter()
            .map(|(id, name)| Application {
                id: id.clone(),
                name: name.clone(),
                icon: None,
            })
            .collect();
        list.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        list
    }

    pub fn app_nodes(&self, id: &str) -> Vec<&Node> {
        self.nodes
            .iter()
            .filter(|n| n.app.as_ref().is_some_and(|(key, _)| key == id))
            .collect()
    }
}
