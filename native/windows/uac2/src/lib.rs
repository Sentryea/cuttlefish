mod audio;
mod busclock;
mod event;
mod protocol;
mod session;
mod uac2;

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub use audio::{BridgeStats, DirectionStats};
use protocol::*;
pub use uac2::{ChannelLayout, Endpoint, SAMPLE_RATE};

pub fn serial(id: u64) -> String {
    format!("CF-UAC2-{id:016X}")
}

struct Export {
    device: Arc<Endpoint>,
    peer: Option<u64>,
}

#[derive(Default)]
struct Registry {
    devices: HashMap<u64, Export>,
    peers: HashMap<u64, TcpStream>,
    stopping: bool,
}

pub struct Host {
    address: SocketAddr,
    registry: Arc<Mutex<Registry>>,
    listener: Option<JoinHandle<()>>,
}

impl Host {
    pub fn start() -> Result<Self, String> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
        let address = listener.local_addr().map_err(|e| e.to_string())?;
        let registry = Arc::new(Mutex::new(Registry::default()));
        let shared = Arc::clone(&registry);
        let worker = thread::Builder::new()
            .name("cuttlefish-usbip".into())
            .spawn(move || accept(listener, shared))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            address,
            registry,
            listener: Some(worker),
        })
    }

    pub fn port(&self) -> u16 {
        self.address.port()
    }

    pub fn publish(&mut self, id: u64, name: &str) -> Result<Arc<Endpoint>, String> {
        self.publish_layout(id, name, ChannelLayout::Stereo)
    }

    pub fn publish_layout(
        &mut self,
        id: u64,
        name: &str,
        layout: ChannelLayout,
    ) -> Result<Arc<Endpoint>, String> {
        let mut registry = self.registry.lock().unwrap();
        if registry.devices.contains_key(&id) {
            return Err("USB audio endpoint already published".into());
        }
        let number = (1..=127)
            .find(|n| {
                registry
                    .devices
                    .values()
                    .all(|entry| entry.device.number != *n)
            })
            .ok_or("no available USB device number")?;
        let mut nonce = [0u8; 14];
        getrandom::fill(&mut nonce).map_err(|e| e.to_string())?;
        let bus_id = nonce.iter().map(|b| format!("{b:02x}")).collect();
        let device = Arc::new(Endpoint::new(number, bus_id, &serial(id), name, layout)?);
        registry.devices.insert(
            id,
            Export {
                device: Arc::clone(&device),
                peer: None,
            },
        );
        Ok(device)
    }

    pub fn withdraw(&mut self, id: u64) {
        let mut registry = self.registry.lock().unwrap();
        if let Some(export) = registry.devices.remove(&id) {
            export.device.retire();
            if let Some(socket) = export.peer.and_then(|peer| registry.peers.get(&peer)) {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        {
            let mut registry = self.registry.lock().unwrap();
            registry.stopping = true;
            for (_, export) in registry.devices.drain() {
                export.device.retire();
            }
            for stream in registry.peers.values() {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
        let _ = TcpStream::connect_timeout(&self.address, Duration::from_secs(1));
        if let Some(worker) = self.listener.take() {
            let _ = worker.join();
        }
    }
}

fn accept(listener: TcpListener, registry: Arc<Mutex<Registry>>) {
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    for (peer, incoming) in (1u64..).zip(listener.incoming()) {
        let mut state = registry.lock().unwrap();
        if state.stopping {
            break;
        }
        let Ok(stream) = incoming else { continue };
        if state.peers.len() >= state.devices.len() + 8 {
            continue;
        }
        let Ok(copy) = stream.try_clone() else {
            continue;
        };
        state.peers.insert(peer, copy);
        drop(state);
        workers.retain(|worker| !worker.is_finished());
        let shared = Arc::clone(&registry);
        match thread::Builder::new()
            .name("usbip-device".into())
            .spawn(move || {
                let result = serve(&shared, peer, stream);
                let mut state = shared.lock().unwrap();
                if let Some(export) = state
                    .devices
                    .values_mut()
                    .find(|entry| entry.peer == Some(peer))
                {
                    export.device.disconnect();
                    export.peer = None;
                    if let Err(error) = result
                        && !matches!(
                            error.kind(),
                            io::ErrorKind::UnexpectedEof
                                | io::ErrorKind::ConnectionAborted
                                | io::ErrorKind::ConnectionReset
                        )
                    {
                        eprintln!("cuttlefish USB/IP: {error}");
                    }
                }
                state.peers.remove(&peer);
            }) {
            Ok(worker) => workers.push(worker),
            Err(_) => {
                registry.lock().unwrap().peers.remove(&peer);
            }
        }
    }
    for worker in workers {
        let _ = worker.join();
    }
}

fn serve(registry: &Mutex<Registry>, peer: u64, mut stream: TcpStream) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let header = read_op_header(&mut stream)?;
    let mut reply = Vec::new();
    match (header.code, header.status) {
        (OP_REQ_DEVLIST, 0) => {
            append_op_header(&mut reply, OP_REP_DEVLIST, 0);
            reply.extend_from_slice(&0u32.to_be_bytes());
            stream.write_all(&reply)
        }
        (OP_REQ_IMPORT, 0) => {
            let mut bus = [0u8; 32];
            stream.read_exact(&mut bus)?;
            let mut state = registry.lock().unwrap();
            let export = state.devices.values_mut().find(|export| {
                let mut expected = [0u8; 32];
                fixed_string(&mut expected, export.device.bus_id());
                expected == bus && export.peer.is_none()
            });
            let device = export.map(|export| {
                export.peer = Some(peer);
                export.device.connect();
                Arc::clone(&export.device)
            });
            drop(state);
            append_op_header(&mut reply, OP_REP_IMPORT, u32::from(device.is_none()));
            if let Some(device) = device {
                append_usb_device(&mut reply, &device);
                stream.write_all(&reply)?;
                stream.set_read_timeout(None)?;
                session::run(stream, device)
            } else {
                stream.write_all(&reply)
            }
        }
        _ => Err(io::Error::other("unsupported USB/IP handshake")),
    }
}

fn append_usb_device(b: &mut Vec<u8>, d: &Endpoint) {
    let mut path = [0u8; 256];
    let mut bus_id = [0u8; 32];
    fixed_string(
        &mut path,
        &format!("/sys/devices/platform/cuttlefish/{}", d.bus_id),
    );
    fixed_string(&mut bus_id, &d.bus_id);
    b.extend_from_slice(&path);
    b.extend_from_slice(&bus_id);
    let dev = &d.descriptors.device;
    let le16 = |at: usize| u16::from_le_bytes([dev[at], dev[at + 1]]);
    b.extend_from_slice(&1u32.to_be_bytes()); // bus number
    b.extend_from_slice(&d.number.to_be_bytes()); // device number
    b.extend_from_slice(&d.layout().usb_speed().to_be_bytes());
    b.extend_from_slice(&le16(8).to_be_bytes());
    b.extend_from_slice(&le16(10).to_be_bytes());
    b.extend_from_slice(&le16(12).to_be_bytes());
    b.extend_from_slice(&[dev[4], dev[5], dev[6]]);
    b.push(1); // active configuration
    b.push(dev[17]); // configurations
    b.push(3); // interfaces
}

#[cfg(test)]
mod tests;
