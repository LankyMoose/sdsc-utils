#![cfg_attr(windows, windows_subsystem = "windows")]

//! SDSC Utils — tray, DualSense HID, session, and iced UI in one process.

use sdsc_utils::controller::dualsense::battery::{BluetoothControl, ControlTransport};
use sdsc_utils::platform::app_log;
use sdsc_utils::platform::app_meta::{
    DISPLAY_NAME, LOGIN_FLAG, PKG_NAME, PKG_VERSION, REPLACE_FLAG,
};
use sdsc_utils::platform::autostart;
use sdsc_utils::platform::crash_restart::{self, CrashArmed};
use sdsc_utils::platform::trace;
use sdsc_utils::{AppError, AppResult};
use sdsc_utils::{app, controller};
use single_instance::SingleInstance;
use std::env;
use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::OnceLock;

/// Boot-owned tray-arm flag (no leak). The panic hook needs a `&'static`
/// borrow (`set_hook` contract); this `OnceLock` provides it via `get_or_init`.
static CRASH_ARMED: OnceLock<CrashArmed> = OnceLock::new();

fn crash_armed() -> &'static CrashArmed {
    CRASH_ARMED.get_or_init(CrashArmed::new)
}

fn main() -> ExitCode {
    // Crash boot owns the tray-arm flag: `OnceLock` storage outlives `main`,
    // so the panic hook (installed by `app_log::init`) can borrow it for
    // the process lifetime. CLI paths never arm it (see below); only the
    // tray path calls `arm_tray_mode`.
    let crash_armed: &'static CrashArmed = crash_armed();
    // Replay must select its sandbox before the logger opens app.log/trace.
    let raw_args: Vec<String> = env::args().skip(1).collect();
    let replay = trace::replay::prepare(&raw_args);
    app_log::init(crash_armed);

    // CEF re-executes this binary for renderer/GPU/utility processes. This
    // must run before argument parsing and the single-instance guard.
    #[cfg(feature = "cef-engine")]
    if let Some(code) = sdsc_utils::browser::cef_backend::execute_subprocess() {
        return ExitCode::from(u8::try_from(code).unwrap_or(1));
    }

    #[cfg(debug_assertions)]
    sdsc_utils::platform::redraw_stats::init();

    // Pin the rustls provider before the updater (or any other TLS client)
    // touches it; no-op if a default is already installed.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let args: Vec<String> = if replay.is_some() {
        trace::replay::strip_args(&raw_args)
    } else {
        raw_args
    };

    if args.iter().any(|a| a == crash_restart::RELAUNCH_FLAG) {
        return crash_restart::run_relauncher();
    }

    let replacing = args.iter().any(|a| a == REPLACE_FLAG);
    let test_crash_toast = args.iter().any(|a| a == "--test-crash-toast");
    let args: Vec<String> = args
        .into_iter()
        .filter(|a| a != REPLACE_FLAG && a != LOGIN_FLAG && a != "--test-crash-toast")
        .collect();
    if test_crash_toast {
        crash_restart::request_notice();
    }

    if args.iter().any(|a| a == "--help" || a == "-h") {
        attach_console_for_cli();
        print_help();
        return ExitCode::SUCCESS;
    }

    if args.iter().any(|a| a == "--version" || a == "-V") {
        attach_console_for_cli();
        println!("{PKG_NAME} {PKG_VERSION}");
        return ExitCode::SUCCESS;
    }

    if args.iter().any(|a| a.starts_with("--trace-")) {
        attach_console_for_cli();
        return trace::run_cli(&args);
    }

    if args.iter().any(|a| a == "--install-autostart") {
        attach_console_for_cli();
        return match autostart::install() {
            Ok(()) => {
                println!("Autostart installed.");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("error: {err}");
                app_log::error(format!("autostart install failed: {err}"));
                ExitCode::FAILURE
            }
        };
    }

    if args.iter().any(|a| a == "--uninstall-autostart") {
        attach_console_for_cli();
        return match autostart::uninstall() {
            Ok(()) => {
                println!("Autostart removed.");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("error: {err}");
                app_log::error(format!("autostart uninstall failed: {err}"));
                ExitCode::FAILURE
            }
        };
    }

    if args.iter().any(|a| a == "--list-controllers") {
        attach_console_for_cli();
        return list_controllers_cli();
    }

    if let Some(idx) = args.iter().position(|a| a == "--set-lightbar") {
        attach_console_for_cli();
        return set_lightbar_cli(&args[idx + 1..]);
    }

    if let Some(idx) = args.iter().position(|a| a == "--bt-control") {
        attach_console_for_cli();
        return bt_control_cli(&args[idx + 1..]);
    }

    if let Some(unknown) = args.first() {
        attach_console_for_cli();
        eprintln!("error: unknown argument '{unknown}'");
        eprintln!();
        print_help();
        return ExitCode::FAILURE;
    }

    // Replay is diagnostic: never terminate a live app. A unique guard lets a
    // sandboxed replay run alongside the user's tray instance; the sandbox
    // data dir and offscreen windows keep the two isolated.
    let guard_name = if replay.is_some() {
        format!("{PKG_NAME}-replay-{}", std::process::id())
    } else {
        PKG_NAME.to_string()
    };

    // The guard must be held for the whole process lifetime. A renderer
    // reload (`--replace`) spawns its successor before exiting, so the child
    // waits briefly while the parent exits. A fresh launch instead
    // terminates the predecessor and takes over (see `prev_instance`).
    let _instance = match acquire_single_instance(&guard_name, replacing) {
        Ok(instance) => instance,
        Err(code) => return code,
    };

    trace::init();
    crash_restart::arm_tray_mode(crash_armed);

    let result = app::run();
    trace::shutdown();
    if let Err(err) = result {
        app_log::error(format!("app exited with error: {err}"));
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Acquire the single-instance guard.
///
/// A fresh tray launch takes over: it terminates the running predecessor,
/// then retries while the OS releases the guard. A `--replace` child is
/// spawned by its gracefully-exiting parent, so it only waits.
fn acquire_single_instance(name: &str, replacing: bool) -> Result<SingleInstance, ExitCode> {
    // Fast path: no predecessor holds the guard.
    match SingleInstance::new(name) {
        Ok(instance) if instance.is_single() => return Ok(instance),
        Ok(_) => {}
        Err(err) => {
            app_log::error(format!("single-instance init failed: {err}"));
            return Err(ExitCode::FAILURE);
        }
    }

    if !replacing && name == PKG_NAME {
        sdsc_utils::platform::prev_instance::terminate_previous_instances();
    }

    // The predecessor needs a moment to die and release the guard (killed
    // takeover, or gracefully-exiting `--replace` parent).
    let attempts = if replacing { 100 } else { 50 };
    for _ in 0..attempts {
        std::thread::sleep(std::time::Duration::from_millis(100));
        match SingleInstance::new(name) {
            Ok(instance) => {
                if instance.is_single() {
                    return Ok(instance);
                }
            }
            Err(err) => {
                app_log::error(format!("single-instance init failed: {err}"));
                return Err(ExitCode::FAILURE);
            }
        }
    }
    if replacing {
        app_log::info("another instance is already running; exiting");
        Err(ExitCode::SUCCESS)
    } else {
        app_log::error("another instance is already running and did not exit; giving up");
        Err(ExitCode::FAILURE)
    }
}

fn print_help() {
    println!("{DISPLAY_NAME} ({PKG_NAME}) {PKG_VERSION}");
    println!();
    println!("Usage: {PKG_NAME} [OPTIONS]");
    println!();
    println!("Options:");
    println!("  -h, --help                 Show this help and exit");
    println!("  -V, --version              Print version and exit");
    println!("      --install-autostart    Windows: add a Startup entry for this exe");
    println!("      --uninstall-autostart  Windows: remove that Startup entry");
    println!("      --list-controllers     Print connected DualSense pads and exit");
    println!(
        "      --set-lightbar R G B   Set lightbar RGB (0-255) on all connected pads and exit"
    );
    println!(
        "      --bt-control SERIAL on|off  Diagnostic: DualSense feature report 0x08 (Bluetooth control)"
    );
    println!(
        "          [--over auto|usb|bt] [--settle-ms N]  Probe links before/after; stop the tray app first"
    );
    println!("      --trace-list           List recorded trace sessions");
    println!("      --trace-last           Print the latest session action timeline");
    println!("      --trace-actions        Print the latest session action timeline");
    println!("      --trace-follow ID      Print every lane record for flow ID");
    println!("      --trace-repro ID       Print the replay plan for flow ID");
    println!("      --trace-find TEXT      Find actions by URL/action/param text");
    println!("      --trace-failures       Show noop/failed/suppressed actions");
    println!("      --trace-audit          Check action/outcome pairing");
    println!("      --trace-replay SESSION --flow ID  Replay a recorded browser flow");
    println!("      --trace-path           Print the latest trace session directory");
    println!("      --trace-session ID     Select a session for the query");
    println!("      --app ID               Filter actions by app id");
    println!();
    println!("With no options, starts the app (tray + HID + UI in one process).");
}

fn attach_console_for_cli() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn AttachConsole(dw_process_id: u32) -> i32;
            fn AllocConsole() -> i32;
        }

        const ATTACH_PARENT_PROCESS: u32 = 0xFFFFFFFF;
        unsafe {
            if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
                AllocConsole();
            }
        }
        let _ = io::stdout().flush();
    }
}

fn list_controllers_cli() -> ExitCode {
    let spectrum = sdsc_utils::domain::color::SpectrumService::default();
    let claims = sdsc_utils::controller::dualsense::lightbar::ClaimStore::new();
    let lock = sdsc_utils::controller::dualsense::identity::HidIoLock::new();
    let policy = sdsc_utils::controller::hid::policy::Policy::default();
    match controller::hid::poll::poll_controllers(&lock, &policy, &[], &spectrum, &claims) {
        Ok(statuses) => {
            print_controllers(&statuses);
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn print_controllers(statuses: &[controller::model::ControllerStatus]) {
    if statuses.is_empty() {
        println!("No DualSense controllers found.");
    } else {
        println!("{} controller(s):", statuses.len());
        for s in statuses {
            println!(
                "  #{} {} ({}) id={} {}% {}",
                s.index,
                s.product,
                s.links,
                s.serial,
                s.percent,
                s.state.as_str()
            );
        }
    }
}

fn set_lightbar_cli(rgb_args: &[String]) -> ExitCode {
    if rgb_args.len() < 3 {
        eprintln!("error: --set-lightbar requires R G B (0-255)");
        return ExitCode::FAILURE;
    }

    let parse = |s: &str| -> AppResult<u8> {
        s.parse::<u8>()
            .map_err(|_| AppError::Config(format!("invalid RGB component '{s}' (expected 0-255)")))
    };

    let (r, g, b) = match (
        parse(&rgb_args[0]),
        parse(&rgb_args[1]),
        parse(&rgb_args[2]),
    ) {
        (Ok(r), Ok(g), Ok(b)) => (r, g, b),
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    let color = sdsc_utils::domain::color::Rgb::new(r, g, b);

    let any_gamepad = hidapi::HidApi::new()
        .ok()
        .map(|api| api.device_list().any(controller::driver::is_gamepad))
        .unwrap_or(false);
    if !any_gamepad {
        eprintln!("error: no DualSense controllers found");
        return ExitCode::FAILURE;
    }
    match controller::dualsense::lightbar::apply_lightbar_all(
        &controller::dualsense::identity::HidIoLock::new(),
        color,
        &controller::dualsense::lightbar::ClaimStore::new(),
    ) {
        Ok(0) => {
            eprintln!("error: no DualSense controllers found");
            ExitCode::FAILURE
        }
        Ok(n) => {
            println!("Set lightbar to {} on {n} controller(s).", color.to_hex());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Diagnostic spike for feature report `0x08` (Bluetooth control).
///
/// Sends ON/OFF over the requested transport and lists the pad's gamepad HID
/// nodes before/after, so a dual-link pad can show whether the BT nodes
/// actually disappeared while USB stayed alive.
fn bt_control_cli(args: &[String]) -> ExitCode {
    const USAGE: &str = "usage: --bt-control SERIAL on|off [--over auto|usb|bt] [--settle-ms N]";
    let mut positional: Vec<&str> = Vec::new();
    let mut over = ControlTransport::Auto;
    let mut settle_ms = 3000u64;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--over" => {
                let Some(value) = args.get(index + 1) else {
                    eprintln!("error: --over requires auto, usb, or bt");
                    return ExitCode::FAILURE;
                };
                let Some(parsed) = ControlTransport::parse(value) else {
                    eprintln!("error: invalid --over '{value}' (auto, usb, bt)");
                    return ExitCode::FAILURE;
                };
                over = parsed;
                index += 2;
            }
            "--settle-ms" => {
                let Some(value) = args.get(index + 1) else {
                    eprintln!("error: --settle-ms requires a number");
                    return ExitCode::FAILURE;
                };
                let Ok(parsed) = value.parse::<u64>() else {
                    eprintln!("error: invalid --settle-ms '{value}'");
                    return ExitCode::FAILURE;
                };
                settle_ms = parsed;
                index += 2;
            }
            option if option.starts_with("--") => {
                eprintln!("error: unknown --bt-control option '{option}'");
                eprintln!("{USAGE}");
                return ExitCode::FAILURE;
            }
            value => {
                positional.push(value);
                index += 1;
            }
        }
    }

    if positional.len() != 2 {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    }
    let serial = positional[0];
    let Some(control) = BluetoothControl::parse(positional[1]) else {
        eprintln!("error: expected on or off, got '{}'", positional[1]);
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };

    let mut api = match hidapi::HidApi::new() {
        Ok(api) => api,
        Err(err) => {
            eprintln!("error: HID init failed: {err}");
            return ExitCode::FAILURE;
        }
    };

    println!(
        "bt-control: serial={} action={} over={}",
        controller::model::Serial::normalize(serial),
        control.as_str(),
        over.as_str()
    );
    println!("(stop the tray app first if a second HID open is refused)");
    probe_serial_links(&api, serial, "before");

    let result = controller::dualsense::battery::set_bluetooth_control(&api, serial, control, over);
    let mut code = ExitCode::SUCCESS;
    match &result {
        Ok(sent) => println!(
            "sent {} via {} (size={}, crc={:?}) path={}",
            control.as_str(),
            sent.bus.as_str(),
            sent.size,
            sent.crc_seed,
            sent.path
        ),
        Err(err) => {
            eprintln!("error: {err}");
            code = ExitCode::FAILURE;
        }
    }

    if settle_ms > 0 {
        let settle = std::time::Duration::from_millis(settle_ms);
        let started = std::time::Instant::now();
        let mut last = bt_link_probe(&api, serial);
        println!("watch: bt={last} (0x05 + 150 ms read, every 500 ms)");
        loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            if let Err(err) = api.refresh_devices() {
                eprintln!("warning: device-list refresh failed: {err}");
            }
            let now = bt_link_probe(&api, serial);
            if now != last {
                println!("t+{}ms: bt={now}", started.elapsed().as_millis());
                last = now;
            }
            if started.elapsed() >= settle {
                break;
            }
        }
        probe_serial_links(&api, serial, "after");
    }
    code
}

/// Read-proof of the BT link: request full reports (`0x05`) then wait one
/// report interval. A `live=N` is authoritative; `read-err=0x48F` / `none`
/// means the HID node is a ghost. Enumeration alone must not be trusted.
fn bt_link_probe(api: &hidapi::HidApi, serial: &str) -> String {
    let target = controller::model::Serial::normalize(serial);
    for info in api
        .device_list()
        .filter(|d| controller::driver::is_gamepad(d))
    {
        if !matches!(info.bus_type(), hidapi::BusType::Bluetooth) {
            continue;
        }
        let Some(hint) = info.serial_number().filter(|hint| !hint.is_empty()) else {
            continue;
        };
        if controller::model::Serial::normalize(hint) != target {
            continue;
        }
        let Ok(device) = info.open_device(api) else {
            continue;
        };
        let mut feature = vec![0u8; sdsc_utils::domain::protocol::CALIBRATION_FEATURE_SIZE];
        feature[0] = sdsc_utils::domain::protocol::CALIBRATION_FEATURE_REPORT;
        if let Err(err) = device.get_feature_report(&mut feature) {
            return format!("feature-err={err}");
        }
        let mut buf = [0u8; 128];
        return match device.read_timeout(&mut buf, 150) {
            Ok(0) => "no-report".to_string(),
            Ok(n) => format!("live={n}"),
            Err(err) => format!("read-err={err}"),
        };
    }
    "none".to_string()
}

/// Every gamepad HID node whose resolved identity matches `serial`, with a
/// non-blocking read probe so a lingering ghost node is distinguishable from a
/// live link.
fn probe_serial_links(api: &hidapi::HidApi, serial: &str, phase: &str) {
    let target = controller::model::Serial::normalize(serial);
    let mut rows: Vec<(String, String, String)> = Vec::new();
    for info in api
        .device_list()
        .filter(|d| controller::driver::is_gamepad(d))
    {
        let bus = controller::dualsense::battery::bus_label(info.bus_type()).to_string();
        let path = info.path().to_string_lossy().into_owned();
        let Ok(device) = info.open_device(api) else {
            continue;
        };
        let identity = controller::dualsense::identity::resolve_device_identity(info, &device);
        if controller::model::Serial::normalize(identity.as_str()) != target {
            continue;
        }
        // BT pads start in basic mode; request calibration/full reports exactly
        // like the sample path, then allow one report interval.
        if matches!(info.bus_type(), hidapi::BusType::Bluetooth) {
            let mut feature = vec![0u8; sdsc_utils::domain::protocol::CALIBRATION_FEATURE_SIZE];
            feature[0] = sdsc_utils::domain::protocol::CALIBRATION_FEATURE_REPORT;
            let _ = device.get_feature_report(&mut feature);
        }
        let mut buf = [0u8; 128];
        let read = match device.read_timeout(&mut buf, 150) {
            Ok(0) => "no-report".to_string(),
            Ok(n) => format!("report={n}"),
            Err(err) => format!("read-err={err}"),
        };
        rows.push((bus, path, read));
    }
    let usb_paths = rows.iter().filter(|(bus, _, _)| bus == "usb").count();
    let bt_paths = rows.iter().filter(|(bus, _, _)| bus == "bt").count();
    let usb_live = rows
        .iter()
        .filter(|(bus, _, read)| bus == "usb" && read.starts_with("report="))
        .count();
    let bt_live = rows
        .iter()
        .filter(|(bus, _, read)| bus == "bt" && read.starts_with("report="))
        .count();
    println!(
        "{phase}: usb_paths={usb_paths} usb_live={usb_live} bt_paths={bt_paths} bt_live={bt_live}"
    );
    for (bus, path, read) in rows {
        println!("  {bus} {read} {path}");
    }
}
