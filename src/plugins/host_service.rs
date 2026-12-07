//! The engine process main thread owns native CLAP/AU instances. Neither device callbacks
//! nor the IPC request loop wait for a plug-in to initialize. The mixer stays dry until ready.
use soundrouter_hosted::{Host, ParameterSnapshot, PluginKey, Processor};
use std::sync::{mpsc::{self, Receiver, Sender}, OnceLock};
use std::time::Duration;

type Reply = Result<Processor, String>;
enum Command {
    Open(PluginKey, usize, u32, ParameterSnapshot, Sender<Reply>),
    Stop,
}
static CONTROL: OnceLock<Sender<Command>> = OnceLock::new();

pub fn open(key: PluginKey, width: usize, rate: u32, state: ParameterSnapshot) -> Result<Receiver<Reply>, String> {
    let (tx, rx) = mpsc::channel();
    CONTROL.get().ok_or("原生宿主未运行。")?.send(Command::Open(key, width, rate, state, tx)).map_err(|_| "原生宿主已停止。")?;
    Ok(rx)
}

pub fn serve(run: impl FnOnce() -> Result<(), String> + Send) -> Result<(), String> {
    let mut host = Host::new()?;
    let (tx, rx) = mpsc::channel();
    CONTROL.set(tx.clone()).map_err(|_| "此进程已有原生宿主。")?;
    std::thread::scope(|s| {
        let worker = s.spawn(move || {
            struct Stop(Sender<Command>);
            impl Drop for Stop { fn drop(&mut self) { let _ = self.0.send(Command::Stop); } }
            let _stop = Stop(tx);
            run()
        });
        loop {
            let cmd = if host.service() > 0 {
                match rx.recv_timeout(Duration::from_millis(15)) {
                    Ok(cmd) => cmd,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(_) => break,
                }
            } else { match rx.recv() { Ok(cmd) => cmd, Err(_) => break } };
            match cmd {
                Command::Open(key, width, rate, state, reply) => {
                    let opened = host.open(&key, width, rate, rate as usize / 4, &state);
                    let _ = reply.send(opened);
                }
                Command::Stop => break,
            }
        }
        host.service();
        worker.join().map_err(|_| "音频控制线程意外退出。".to_owned())?
    })
}
