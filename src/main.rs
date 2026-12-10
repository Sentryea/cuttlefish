//! Shared entry point for the desktop, CLI and background engine.
#![cfg_attr(all(windows, feature = "windows-desktop"), windows_subsystem = "windows")]

mod analysis;
mod audio;
mod config;
mod control;
#[cfg(feature = "desktop")]
mod desktop;
mod engine_client;
mod ipc;
mod model;
#[cfg_attr(target_os = "macos", path = "../native/macos/paths.rs")]
#[cfg_attr(target_os = "windows", path = "../native/windows/paths.rs")]
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), path = "../native/linux/paths.rs")]
mod platform;
mod plugins;
mod profile;
#[cfg(any(target_os = "linux", windows, test))]
mod publishing;
mod runtime;
mod selftest;
mod virtual_audio;

use serde_json::{json, Value};
use std::{ffi::OsString, path::PathBuf};

const WINDOWS_CLI: bool = cfg!(all(windows, feature = "windows-cli", not(feature = "desktop")));

fn default_store() -> Result<PathBuf, String> {
    #[cfg(all(windows, feature = "windows-uac2-preview"))]
    return platform::usb_preview_config();
    #[cfg(not(all(windows, feature = "windows-uac2-preview")))]
    config::path()
}

fn print_help() {
    let command = if WINDOWS_CLI { "cuttlefish-cli" } else { "cuttlefish" };
    println!("{command}\n");
    #[cfg(feature = "desktop")]
    println!("  {command}                       打开桌面，连接或启动本机引擎");
    let default_config = if cfg!(all(windows, feature = "windows-uac2-preview")) {
        r"%LOCALAPPDATA%\cuttlefish-uac2-preview\Boards.ron"
    } else {
        "~/.config/cuttlefish/Boards.ron（支持 XDG_CONFIG_HOME）"
    };
    println!(
        "  {command} engine serve          前台运行引擎
  {command} engine start          在后台启动或连接引擎
  {command} engine stop           保存停止状态、释放设备并退出引擎
  {command} status [--json]       查看正在运行的引擎和方案
  {command} watch                 持续输出状态和电平（Ctrl-C 断开订阅）
  {command} profile start|stop ID 启动或停止指定方案
  {command} io list               列出可用音频输入、输出与应用
  {command} plugins list          查看插件库
  {command} request <JSON>        发送本地协议命令

  --config <Boards.ron>             使用指定存档，可放在命令前后
                                    默认：{default_config}
  --no-virtual-devices              不发布系统端点"
    );
    #[cfg(feature = "desktop")]
    println!("  --screenshot <file.png>           从存档生成只读画布截图");
    println!("  --selftest                        输出接线规则自检");
}

fn run(args: impl IntoIterator<Item = OsString>) -> Result<(), String> {
    let mut args = args.into_iter();
    let (mut file, mut screenshot, mut probe) = (None, None, None);
    let (mut publish, mut as_json, mut announce) = (true, false, false);
    let mut words = Vec::new();
    while let Some(arg) = args.next() {
        let text = arg.to_str().ok_or("命令名称必须是 UTF-8。")?;
        match text {
            "--config" | "--screenshot" | "--probe-vst3" => {
                let path = args.next().ok_or_else(|| format!("{text} 需要路径。"))?;
                *match text {
                    "--config" => &mut file,
                    "--screenshot" => &mut screenshot,
                    _ => &mut probe,
                } = Some(PathBuf::from(path));
            }
            "--list-au" | "--probe-clap" | "--probe-hosted" => {
                let host = soundrouter_hosted::Host::new()?;
                let data = match text {
                    "--list-au" => json!(host.audio_units()?),
                    "--probe-clap" => json!(host.probe_clap(&PathBuf::from(args.next().ok_or("缺少 CLAP 路径。")?))?),
                    _ => { let key = args.next().and_then(|s|s.into_string().ok()).ok_or("缺少插件类别。")?;
                        let key=serde_json::from_str(&key).map_err(|e|e.to_string())?;
                        let width=args.next().and_then(|s|s.to_str()?.parse().ok()).ok_or("缺少插件通道数。")?;
                        let rate:u32=args.next().and_then(|s|s.to_str()?.parse().ok()).ok_or("缺少插件采样率。")?;
                        json!(host.probe_parameters_at(&key,width,rate,rate as usize / 4)?) },
                }; println!("cuttlefish-probe:{data}"); return Ok(());
            }
            "--no-virtual-devices" => publish = false,
            "--json" => as_json = true,
            "--announce" => announce = true,
            "--selftest" => {
                println!("{}settings: {}", selftest::report(), audio::settings());
                return Ok(());
            }
            "--help" | "-h" | "help" => {
                print_help();
                return Ok(());
            }
            "--version" | "-V" => {
                println!("cuttlefish {}", env!("CUTTLEFISH_PRODUCT_VERSION"));
                return Ok(());
            }
            _ if text.starts_with('-') => {
                return Err(format!("未知选项 {text}。使用 --help 查看用法。"))
            }
            _ => words.push(text.to_owned()),
        }
    }
    if let Some(path) = probe {
        let result = match words.as_slice() {
            [] => json!(plugins::vst3::probe_classes(&path)?),
            [cid] => json!(plugins::vst3::probe_parameters(&plugins::vst3::PluginKey::from_cid(path, cid)?)?),
            _ => return Err("VST3 探测只接受一个类别 CID。".into()),
        };
        println!("cuttlefish-probe:{result}");
        return Ok(());
    }
    if WINDOWS_CLI {
        if screenshot.is_some() {
            return Err("请用 cuttlefish.exe 生成画布截图。".into());
        }
        if words.is_empty() {
            print_help();
            return Ok(());
        }
    }
    let store = file.map_or_else(default_store, Ok);
    if words.is_empty() {
        #[cfg(feature = "desktop")]
        {
            #[cfg(all(windows, feature = "windows-desktop"))]
            let interactive = screenshot.is_none();
            let result = store.and_then(|path| desktop::run(&path, publish, screenshot));
            #[cfg(all(windows, feature = "windows-desktop"))]
            if interactive {
                if let Err(error) = &result {
                    rfd::MessageDialog::new()
                        .set_title("cuttlefish")
                        .set_description(error)
                        .set_level(rfd::MessageLevel::Error)
                        .show();
                }
            }
            return result;
        }
        #[cfg(not(feature = "desktop"))]
        {
            store?;
            let _ = screenshot;
            return Err("此构建仅含 CLI。使用 --help 查看命令。".into());
        }
    }
    let store = store?;
    if screenshot.is_some() {
        return Err("--screenshot 只能用于桌面入口。".into());
    }
    let client = ipc::Client::new(&store, publish).map_err(|e| e.to_string())?;
    let parts: Vec<&str> = words.iter().map(String::as_str).collect();
    if parts == ["watch"] {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        return client
            .subscribe(|frame| writeln!(out, "{frame}").and_then(|_| out.flush()).is_ok());
    }
    let request = match parts.as_slice() {
        ["engine", "serve"] => return engine_client::serve(&client, publish, announce),
        ["engine", "start"] => {
            let state = client.ensure_running(publish)?;
            return print_state(state, as_json);
        }
        ["engine", "stop"] => json!({"op":"quit"}),
        ["status"] => return print_state(client.request(json!({"op":"status"}))?, as_json),
        ["profile", cmd @ ("start" | "stop"), id] => {
            let id: u64 = id.parse().map_err(|_| "方案 ID 必须是正整数。")?;
            if *cmd == "start" {
                client.ensure_running(publish)?;
            }
            json!({"op":format!("profile.{cmd}"),"id":id})
        }
        ["io", "list"] => json!({"op":"io.list"}),
        ["plugins", "list"] => json!({"op":"plugins.list"}),
        ["request", data] => serde_json::from_str(data).map_err(|e| format!("无效的 JSON：{e}"))?,
        _ => {
            return Err(format!(
                "未知命令或参数：{}。使用 --help 查看用法。",
                parts.join(" ")
            ))
        }
    };
    let value = client.request(request)?;
    if value.get("profiles").is_some() && parts.first() != Some(&"request") {
        print_state(value, as_json)
    } else {
        println!("{value}");
        Ok(())
    }
}

fn print_state(state: Value, as_json: bool) -> Result<(), String> {
    if as_json {
        println!("{state}");
        return Ok(());
    }
    println!(
        "引擎 {} · {}",
        state["pid"],
        state["config_path"].as_str().unwrap_or("")
    );
    for p in state["profiles"].as_array().into_iter().flatten() {
        println!(
            "{}\t{}\t{}",
            p["id"],
            if p["enabled"] == true {
                "运行中"
            } else {
                "已停止"
            },
            p["name"].as_str().unwrap_or("")
        );
    }
    Ok(())
}

fn main() {
    if let Err(e) = run(std::env::args_os().skip(1)) {
        eprintln!("cuttlefish: {e}");
        std::process::exit(1);
    }
}
