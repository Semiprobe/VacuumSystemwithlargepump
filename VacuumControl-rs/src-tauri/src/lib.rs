//! VacuumControl Tauri backend — Agilent turbo (TV 1001 Navigator / TwisTorr),
//! scroll pump, AGC-100 / XGS-600 gauge, valves on the stage controller.
//!
//! Modules:
//!   * `state`     — `SystemState` sent to the UI, turbo / sequence enums.
//!   * `settings`  — persisted config (serial ports, interlock limits, timeouts).
//!   * `hardware`  — `Hardware` trait + `demo` simulator and `real` Agilent impl.
//!   * `interlock` — the safety interlocks; every pump / valve change goes through it.
//!   * `sequencer` — pumpdown / vent / emergency stop.
//!   * `csv_log`   — per-session CSV logger.
//!   * `semiserver` — link to SemiServer, for valves on the stage controller.
//!   * `commands`  — Tauri command surface.
//!
//! The poll loop reads the rig every 250 ms, works out the interlock
//! checklist, trips an emergency stop on turbo over-temperature, writes a
//! CSV row, and emits `system-update`.

mod commands;
mod csv_log;
mod hardware;
mod interlock;
mod semiserver;
mod sequencer;
mod settings;
mod state;

use commands::AppState;
use csv_log::CsvLogger;
use hardware::demo::DemoHardware;
use interlock::Snapshot;
use sequencer::Sequencer;
use settings::Settings;
use hardware::Valve;
use settings::ScrollControl;
use state::{Layout, SystemState, TurboState};
use std::sync::{Arc, Mutex};
use tauri::{Emitter, Manager};
use tokio::time::{sleep, Duration};

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let mut settings = Settings::load();
            let mut startup_error = None;
            // Backend messages for the UI's event log ("app-log").
            let log_handle = app.handle().clone();
            let log: semiserver::LogFn = Arc::new(move |text: String, error: bool| {
                let _ = log_handle.emit("app-log", serde_json::json!({ "text": text, "error": error }));
            });
            let link = semiserver::Link::new(log.clone());
            let hw = commands::open_hardware(&settings, &link, &log).unwrap_or_else(|e| {
                settings.demo_mode = true;
                link.stop();
                startup_error = Some(format!("Could not open the hardware: {e}. Running in demo mode."));
                Arc::new(DemoHardware::new(&settings))
            });
            let seq = Sequencer::new();
            let csv = Arc::new(CsvLogger::new());
            let _ = csv.open_session(&settings.csv_log_dir);

            app.manage(AppState {
                system:   Mutex::new(SystemState {
                    demo_mode: settings.demo_mode,
                    last_error: startup_error,
                    ..SystemState::default()
                }),
                settings: Mutex::new(settings),
                hw:       Mutex::new(hw),
                seq:      seq.clone(),
                csv,
                link,
                log,
            });

            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move { run_poll_loop(handle).await });

            // Forward every sequencer update to the UI.
            let handle2 = app.handle().clone();
            seq.set_listener(move |u| {
                let _ = handle2.emit("seq-update", serde_json::json!({
                    "state":    format!("{:?}", u.state),
                    "title":    u.title,
                    "progress": u.progress,
                    "message":  u.message,
                }));
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_settings,
            commands::save_settings,
            commands::list_serial_ports,
            commands::get_system,
            commands::set_valve,
            commands::set_turbo,
            commands::set_scroll,
            commands::start_pump_down,
            commands::start_vent,
            commands::emergency_stop,
            commands::agc_command,
        ])
        .run(tauri::generate_context!())
        .expect("Vacuum Control failed to start");
}

async fn run_poll_loop(app: tauri::AppHandle) {
    let mut overtemp_tripped = false;
    loop {
        let (hw, set, seq) = {
            let st = app.state::<AppState>();
            let hw = st.hw.lock().unwrap().clone();
            let set = st.settings.lock().unwrap().clone();
            (hw, set, st.seq.clone())
        };

        let chamber = hw.read_chamber().await;
        let foreline = hw.read_foreline().await;
        let turbo   = hw.read_turbo().await;
        let outputs = hw.outputs();

        // Over-temperature: stop the turbo, once per excursion.
        let temp = turbo.as_ref().ok().and_then(|t| t.temp_c);
        let hot = temp.is_some_and(|t| t >= set.turbo_overtemp_c);
        if hot && !overtemp_tripped && turbo.as_ref().is_ok_and(|t| t.powered) {
            overtemp_tripped = true;
            let msg = format!("Turbo over-temperature ({:.1} °C, limit {:.1} °C)",
                              temp.unwrap_or_default(), set.turbo_overtemp_c);
            let _ = app.emit("seq-error", &msg);
            seq.emergency_stop(&*hw, &set, &msg).await;
        }
        if !hot { overtemp_tripped = false; }

        // The pump's first run (a soft start) reached full speed: remember it,
        // so later starts are normal ones unless soft start is asked for.
        if turbo.as_ref().is_ok_and(|t| t.soft_start_completed) && !set.turbo_first_soft_start_done {
            let st = app.state::<AppState>();
            let mut s = st.settings.lock().unwrap();
            s.turbo_first_soft_start_done = true;
            s.save();
            (st.log)("Turbo first-run soft start complete: later starts are normal starts".into(), false);
        }

        {
            let st = app.state::<AppState>();
            let mut s = st.system.lock().unwrap();
            match &chamber {
                Ok(p)  => s.chamber_mbar = *p,
                Err(e) => { s.chamber_mbar = None; s.last_error = Some(format!("Gauge: {e}")); }
            }
            match &foreline {
                Ok(p)  => s.foreline_mbar = *p,
                Err(e) => { s.foreline_mbar = None; s.last_error = Some(format!("Foreline gauge: {e}")); }
            }
            match &turbo {
                Ok(t) => {
                    s.turbo_speed_pct = t.speed_pct;
                    s.turbo_current_a = t.current_a;
                    s.turbo_temp_c    = t.temp_c;
                    s.turbo_state     = t.state;
                    s.turbo_powered   = t.powered;
                }
                Err(e) => {
                    s.turbo_state = TurboState::Faulted;
                    s.last_error  = Some(format!("Turbo: {e}"));
                }
            }
            s.outputs = outputs;
            let snap = Snapshot {
                chamber_mbar:  s.chamber_mbar,
                foreline_mbar: s.foreline_mbar,
                speed_pct:     s.turbo_speed_pct,
                turbo_powered: s.turbo_powered,
                out:           outputs,
            };
            s.interlocks = interlock::status(&snap, &set);
            s.sequence_running = seq.is_running();
            s.demo_mode = set.demo_mode;
            s.layout = Layout {
                roughing: set.fitted(Valve::Roughing),
                backing:  set.fitted(Valve::Backing),
                gate:     set.fitted(Valve::Gate),
                vent:     set.fitted(Valve::Vent),
                scroll_manual: set.scroll_control == ScrollControl::Manual,
                foreline: set.has_foreline(),
            };
            s.semiserver = (!set.demo_mode && set.uses_stage_valves()).then(|| st.link.is_connected());
            st.csv.log_row(&s);
            let _ = app.emit("system-update", &*s);
            // An error is reported once; the UI logs it.
            s.last_error = None;
        }

        sleep(Duration::from_millis(250)).await;
    }
}
