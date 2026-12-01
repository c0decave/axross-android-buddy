//! A fake `fastboot` for the tests: phones in bootloader mode, their state
//! in the JSON file `FAKE_FASTBOOT_STATE` names (read, changed, written
//! back by each run). Prints as the real one does (most to stderr).

use std::time::Duration;

use serde_json::{Value, json};

fn main() {
    let path = std::env::var("FAKE_FASTBOOT_STATE").expect("FAKE_FASTBOOT_STATE");
    let mut state: Value = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| json!({"devices": [], "log": []}));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = run(&mut state, &args);
    let tmp = format!("{path}.tmp{}", std::process::id());
    std::fs::write(&tmp, serde_json::to_vec_pretty(&state).unwrap()).unwrap();
    std::fs::rename(&tmp, &path).unwrap();
    std::process::exit(code);
}

fn run(state: &mut Value, args: &[String]) -> i32 {
    let (serial, rest) = if args.first().map(String::as_str) == Some("-s") {
        (args.get(1).cloned(), &args[2.min(args.len())..])
    } else {
        (None, args)
    };
    state["log"].as_array_mut().unwrap().push(json!(args));
    let Some(cmd) = rest.first().map(String::as_str) else {
        eprintln!("fastboot: usage: no command");
        return 1;
    };
    if cmd == "devices" {
        for d in state["devices"].as_array().unwrap() {
            println!(
                "{}\tfastboot usb:{}",
                d["serial"].as_str().unwrap(),
                d["usb"].as_str().unwrap_or("")
            );
        }
        return 0;
    }
    let Some(serial) = serial else {
        eprintln!("fastboot: error: no -s");
        return 1;
    };
    let devs = state["devices"].as_array().unwrap();
    let hits: Vec<usize> = devs
        .iter()
        .enumerate()
        .filter(|(_, d)| d["serial"] == serial.as_str())
        .map(|(i, _)| i)
        .collect();
    let Some(&i) = hits.first() else {
        eprintln!("< waiting for {serial} >");
        return 1;
    };
    let delay = state["flash_ms"].as_u64().unwrap_or(0);
    let dev = &mut state["devices"][i];
    let vars = dev["vars"].as_object_mut().unwrap();
    match (cmd, rest.get(1).map(String::as_str)) {
        ("getvar", Some("all")) => {
            for (k, v) in vars.iter() {
                eprintln!("(bootloader) {k}: {}", v.as_str().unwrap_or(""));
            }
            eprintln!("all: ");
            eprintln!("Finished. Total time: 0.002s");
            0
        }
        ("getvar", Some(k)) => {
            eprintln!("{k}: {}", vars.get(k).and_then(Value::as_str).unwrap_or(""));
            eprintln!("Finished. Total time: 0.001s");
            0
        }
        ("set_active", Some(s @ ("a" | "b"))) => {
            vars.insert("current-slot".into(), json!(s));
            eprintln!("Setting current slot to '{s}'  OKAY");
            0
        }
        ("flashing", Some("unlock" | "unlock_critical")) => {
            vars.insert("unlocked".into(), json!("yes"));
            eprintln!("OKAY");
            0
        }
        ("flashing", Some("lock" | "lock_critical")) => {
            vars.insert("unlocked".into(), json!("no"));
            eprintln!("OKAY");
            0
        }
        ("flash", _) => {
            let file = rest.last().unwrap();
            if !std::path::Path::new(file).is_file() {
                eprintln!("fastboot: error: cannot load '{file}'");
                return 1;
            }
            std::thread::sleep(Duration::from_millis(delay));
            let part = &rest[rest.len() - 2];
            eprintln!("Sending '{part}' OKAY");
            eprintln!("Writing '{part}' OKAY");
            eprintln!("Finished. Total time: 0.010s");
            0
        }
        ("erase" | "format", Some(p)) => {
            eprintln!("Erasing '{p}' OKAY");
            0
        }
        ("reboot", _) | ("boot", _) | ("oem", _) => {
            eprintln!("OKAY");
            0
        }
        _ => {
            eprintln!("fastboot: usage: unknown command {cmd}");
            1
        }
    }
}
