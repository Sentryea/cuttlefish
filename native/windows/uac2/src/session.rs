use crate::busclock::current_bus_time;
use crate::event::Event;
use crate::protocol::*;
use crate::uac2::{
    ChannelLayout, Endpoint, REQUEST_CLEAR_FEATURE, REQUEST_SET_CONFIGURATION, REQUEST_SET_INTERFACE,
    parse_setup,
};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const MAX_TRANSFERS: usize = 64;
const MAX_BYTES: usize = 160 * 1024;

struct Transfer {
    request: SubmitRequest,
    packets: Vec<IsoPacket>,
    data: Vec<u8>,
    end_frame: u64,
    generation: Option<u64>,
}

struct Session {
    stream: TcpStream,
    reply: Vec<u8>,
    pending: Vec<Transfer>,
    next: [u64; 3],
    stopped: bool,
}

impl Session {
    fn reply(
        &mut self,
        transfer: &Transfer,
        status: i32,
        actual: usize,
        payload: &[u8],
    ) -> io::Result<()> {
        self.reply.clear();
        append_ret_submit(
            &mut self.reply,
            &transfer.request,
            status,
            actual as u32,
            payload,
            &transfer.packets,
            0,
        );
        self.stream.write_all(&self.reply)
    }

    fn submit(&mut self, mut transfer: Transfer, device: &Endpoint) -> io::Result<()> {
        let req = transfer.request;
        let ep = req.basic.endpoint as usize;
        if ep == 0 && !req.is_isochronous() {
            let setup = parse_setup(&req.setup).map_err(io::Error::other)?;
            let (mut payload, status) = device.handle_control(setup, &transfer.data);
            if status == STATUS_OK {
                let resets: &[usize] = match (setup.request_type, setup.request) {
                    (0, REQUEST_SET_CONFIGURATION) => &[1, 2],
                    (1, REQUEST_SET_INTERFACE) => &[setup.index as usize],
                    (2, REQUEST_CLEAR_FEATURE) if setup.value == 0 => {
                        &[(setup.index & 0x0f) as usize]
                    }
                    _ => &[],
                };
                for &endpoint in resets {
                    if endpoint < self.next.len()
                        && !self
                            .pending
                            .iter()
                            .any(|p| p.request.basic.endpoint as usize == endpoint)
                    {
                        self.next[endpoint] = 0;
                    }
                }
            }
            payload.truncate(req.transfer_buffer_length as usize);
            let actual = if req.basic.direction == DIRECTION_OUT {
                payload.clear();
                transfer.data.len()
            } else {
                payload.len()
            };
            return self.reply(&transfer, status, actual, &payload);
        }
        if !req.is_isochronous()
            || !matches!(
                (ep, req.basic.direction),
                (1, DIRECTION_OUT) | (2, DIRECTION_IN)
            )
        {
            return self.reply(&transfer, STATUS_PIPE, 0, &[]);
        }
        if self.pending.len() >= MAX_TRANSFERS
            || self
                .pending
                .iter()
                .any(|p| p.request.basic.sequence == req.basic.sequence)
        {
            return Err(invalid("unexpected isochronous transfer queue"));
        }
        let start = self.next[ep].max(current_bus_time().frame() + 1);
        transfer.request.start_frame = start as u32;
        let bus_frames = req
            .number_of_packets
            .div_ceil(device.layout().packets_per_bus_frame());
        transfer.end_frame = start + u64::from(bus_frames);
        self.next[ep] = transfer.end_frame;
        if transfer.packets.iter().any(|packet| packet.length != 0) {
            transfer.generation = device.submit_transfer(req.basic.direction == DIRECTION_IN);
        }
        self.pending.push(transfer);
        Ok(())
    }

    fn unlink(&mut self, basic: &BasicHeader, target: u32, device: &Endpoint) -> io::Result<()> {
        let status = if let Some(index) = self
            .pending
            .iter()
            .position(|p| p.request.basic.sequence == target)
        {
            let transfer = self.pending.remove(index);
            let endpoint = transfer.request.basic.endpoint;
            if let Some(generation) = transfer.generation {
                device.cancel_transfer(transfer.request.basic.direction == DIRECTION_IN, generation);
            }
            if !self
                .pending
                .iter()
                .any(|p| p.request.basic.endpoint == endpoint)
            {
                self.next[endpoint as usize] = 0;
            }
            STATUS_CONN_RESET
        } else {
            STATUS_OK
        };
        self.reply.clear();
        append_ret_unlink(&mut self.reply, basic, status);
        self.stream.write_all(&self.reply)
    }

    fn complete(&mut self, mut transfer: Transfer, device: &Endpoint) -> io::Result<()> {
        let capture = transfer.request.basic.direction == DIRECTION_IN;
        let mut length = 0;
        for packet in &mut transfer.packets {
            packet.actual_length = packet.length;
            packet.status = STATUS_OK;
            length += packet.length as usize;
        }
        if capture {
            transfer.data.resize(length, 0);
        }
        if let Some(generation) = transfer.generation {
            device.complete_transfer(capture, generation, &mut transfer.data, &transfer.packets);
        }
        let payload = if capture {
            transfer.data.as_slice()
        } else {
            &[]
        };
        self.reply(&transfer, STATUS_OK, length, payload)
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn receive(
    reader: &mut ConnReader<impl Read>,
    basic: BasicHeader,
    layout: ChannelLayout,
) -> io::Result<Transfer> {
    let request = read_submit_body(reader, basic)?;
    let size = request.transfer_buffer_length as usize;
    let max_packets = if layout.usb_speed() == SPEED_HIGH { 1024 } else { 255 };
    if size > MAX_BYTES
        || basic.direction > DIRECTION_IN
        || (request.is_isochronous() && request.number_of_packets > max_packets)
    {
        return Err(invalid("invalid USB transfer size or direction"));
    }
    let mut data = Vec::new();
    if basic.direction == DIRECTION_OUT {
        data.resize(size, 0);
        reader.read_exact(&mut data)?;
    }
    let mut packets = Vec::new();
    read_iso_packets(reader, request.number_of_packets, &mut packets)?;
    let mut previous_end = 0;
    let packet_bytes = layout.packet_bytes();
    let frame_bytes = layout.frame_bytes();
    for packet in &packets {
        let offset = packet.offset as usize;
        let count = packet.length as usize;
        if count > packet_bytes
            || count % frame_bytes != 0
            || offset < previous_end
            || offset > size
            || count > size - offset
        {
            return Err(invalid("invalid USB audio packet layout"));
        }
        previous_end = offset + count;
    }
    Ok(Transfer {
        request,
        packets,
        data,
        end_frame: 0,
        generation: None,
    })
}

fn complete_when_due(session: &Mutex<Session>, device: &Endpoint, event: &Event) {
    loop {
        let deadline = {
            let mut state = session.lock().unwrap();
            if state.stopped {
                return;
            }
            if let Some((index, end)) = state
                .pending
                .iter()
                .enumerate()
                .map(|(index, p)| (index, p.end_frame))
                .min_by_key(|(_, end)| *end)
            {
                let now = current_bus_time();
                if now.frame() >= end {
                    let transfer = state.pending.remove(index);
                    if state.complete(transfer, device).is_err() {
                        let _ = state.stream.shutdown(Shutdown::Both);
                        return;
                    }
                    continue;
                }
                let precise = now.frame_start(end);
                Some(if precise > now.wall {
                    precise
                } else {
                    Instant::now() + Duration::from_micros(500)
                })
            } else {
                None
            }
        };
        event.wait(deadline);
    }
}

struct SessionReader<'a> {
    socket: TcpStream,
    device: &'a Endpoint,
}

impl Read for SessionReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.device.is_retired() {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            match self.socket.read(buffer) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    continue;
                }
                result => return result,
            }
        }
    }
}

pub(crate) fn run(stream: TcpStream, device: Arc<Endpoint>) -> io::Result<()> {
    let socket = stream.try_clone()?;
    socket.set_read_timeout(Some(Duration::from_millis(250)))?;
    let mut reader = ConnReader::new(
        SessionReader {
            socket,
            device: &device,
        },
        16 * 1024,
    );
    let session = Mutex::new(Session {
        stream,
        reply: Vec::new(),
        pending: Vec::new(),
        next: [0; 3],
        stopped: false,
    });
    let event = Event::new();
    thread::scope(|scope| {
        let worker = thread::Builder::new()
            .name("usbip-audio".into())
            .spawn_scoped(scope, || complete_when_due(&session, &device, &event))?;
        let result = (|| loop {
            let basic = read_basic_header(&mut reader)?;
            match basic.command {
                CMD_SUBMIT => {
                    let transfer = receive(&mut reader, basic, device.layout())?;
                    session.lock().unwrap().submit(transfer, &device)?;
                }
                CMD_UNLINK => {
                    let body = reader.read_fixed(UNLINK_BODY_SIZE)?;
                    let target = u32::from_be_bytes(body[..4].try_into().unwrap());
                    session.lock().unwrap().unlink(&basic, target, &device)?;
                }
                _ => return Err(invalid("unsupported USB/IP command")),
            }
            event.signal();
        })();
        session.lock().unwrap().stopped = true;
        event.signal();
        worker
            .join()
            .map_err(|_| io::Error::other("USB audio worker stopped"))?;
        result
    })
}
