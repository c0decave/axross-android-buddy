//! A fake `fastboot` for the tests: phones in bootloader mode, their state
//! in the JSON file `FAKE_FASTBOOT_STATE` names (read, changed, written
//! back by each run). Prints as the real one does (most to stderr).

use std::time::Duration;

use serde_json::{Value, json};

fn main() {
    let path = std::env::var("FAKE_FASTBOOT_STATE").expect("FAKE_FASTBOOT_STATE");
    // (one run at a time: the app's watcher runs `devices` every few
    // seconds, and a run that read the state before a `flash` wrote it
    // back would undo the flash - CI macOS, version-baseband)
    let lock = std::fs::File::create(format!("{path}.lock")).expect("the state's lock file");
    lock.lock().expect("the state's lock");
    let mut state: Value = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| json!({"devices": [], "log": []}));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = run(&mut state, &args);
    let tmp = format!("{path}.tmp{}", std::process::id());
    std::fs::write(&tmp, serde_json::to_vec_pretty(&state).unwrap()).unwrap();
    std::fs::rename(&tmp, &path).unwrap();
    drop(lock);
    std::process::exit(code);
}

fn run(state: &mut Value, args: &[String]) -> i32 {
    let (serial, rest) = if args.first().map(String::as_str) == Some("-s") {
        (args.get(1).cloned(), &args[2.min(args.len())..])
    } else {
        (None, args)
    };
    state["log"].as_array_mut().unwrap().push(json!(args));
    // (options before the command: -w, --disable-verity, ...)
    let opts: Vec<String> = rest
        .iter()
        .take_while(|a| a.starts_with('-'))
        .cloned()
        .collect();
    let rest = &rest[opts.len()..];
    let wipe = opts.iter().any(|o| o == "-w");
    if rest.is_empty() && wipe {
        if let Some(i) = state["devices"]
            .as_array()
            .unwrap()
            .iter()
            .position(|d| Some(d["serial"].as_str().unwrap_or("")) == serial.as_deref())
        {
            state["devices"][i]["wiped"] = json!(true);
            eprintln!("Erasing 'userdata' OKAY");
            return 0;
        }
        eprintln!("< waiting for any device >");
        return 1;
    }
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
    match (cmd, rest.get(1).map(String::as_str)) {
        ("flashing", Some("get_unlock_ability")) => {
            let a = dev["vars"]["unlock_ability"]
                .as_str()
                .unwrap_or("1")
                .to_owned();
            eprintln!("(bootloader) get_unlock_ability: {a}");
            eprintln!("OKAY");
            return 0;
        }
        ("flashing", Some("unlock" | "unlock_critical"))
            if dev["vars"]["unlock_ability"].as_str() == Some("0") =>
        {
            eprintln!("FAILED (remote: 'Flashing Unlock is not allowed')");
            return 1;
        }
        ("fetch", Some(part)) => {
            if dev["vars"]["is-userspace"].as_str() != Some("yes") {
                eprintln!("FAILED (remote: 'Unknown command')");
                return 1;
            }
            let Some(hex) = dev["images"][part].as_str() else {
                eprintln!("FAILED (remote: 'Fetch is not allowed for this partition')");
                return 1;
            };
            let bytes: Vec<u8> = (0..hex.len() / 2)
                .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
                .collect();
            std::fs::write(rest.last().unwrap(), bytes).unwrap();
            eprintln!("Fetching '{part}' OKAY");
            return 0;
        }
        ("update", Some(zip)) => {
            std::thread::sleep(Duration::from_millis(delay));
            let mut z = match buddy_fastboot::zip::Zip::open(std::path::Path::new(zip)) {
                Ok(z) => z,
                Err(e) => {
                    eprintln!("fastboot: error: {e}");
                    return 1;
                }
            };
            let info = z.find("android-info.txt").cloned();
            let Some(info) = info else {
                eprintln!("fastboot: error: no android-info.txt");
                return 1;
            };
            let text = String::from_utf8_lossy(&z.read_small(&info, 65536).unwrap()).into_owned();
            let info = buddy_fastboot::factory::parse_android_info(&text);
            let vars = dev["vars"].clone();
            for r in &info.requires {
                let have = vars[r.var.as_str()].as_str().unwrap_or("");
                if !r.passes(have) {
                    eprintln!("FAILED: requirement {} not met ({have})", r.var);
                    return 1;
                }
            }
            let parts: Vec<String> = z
                .entries
                .iter()
                .filter_map(|e| e.name.strip_suffix(".img").map(str::to_owned))
                .collect();
            for p in &parts {
                eprintln!("Sending '{p}' OKAY");
                eprintln!("Writing '{p}' OKAY");
                dev["flashed"]
                    .as_array_mut()
                    .map(|a| a.push(json!(p)))
                    .unwrap_or_else(|| dev["flashed"] = json!([p]));
            }
            if wipe {
                dev["wiped"] = json!(true);
                eprintln!("Erasing 'userdata' OKAY");
            }
            dev["updated"] = json!(zip);
            eprintln!("Rebooting OKAY");
            return 0;
        }
        _ => {}
    }
    if cmd == "flash" && rest.len() >= 3 {
        let file = rest.last().unwrap().clone();
        let part = rest[rest.len() - 2].clone();
        if let Ok(b) = std::fs::read(&file) {
            let t = String::from_utf8_lossy(&b[..b.len().min(200)]).into_owned();
            if let Some(v) = t.strip_prefix("FAKE-VERSION ") {
                let v = v.lines().next().unwrap_or("").trim().to_owned();
                match part.as_str() {
                    "bootloader" => dev["vars"]["version-bootloader"] = json!(v),
                    "radio" => dev["vars"]["version-baseband"] = json!(v),
                    _ => {}
                }
            }
            let entry = if opts.is_empty() {
                json!(part)
            } else {
                json!(format!("{} {part}", opts.join(" ")))
            };
            dev["flashed"]
                .as_array_mut()
                .map(|a| a.push(entry.clone()))
                .unwrap_or_else(|| dev["flashed"] = json!([entry]));
        }
    }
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
        ("reboot", Some("fastboot")) => {
            vars.insert("is-userspace".into(), json!("yes"));
            eprintln!("Rebooting into fastboot OKAY");
            0
        }
        ("reboot", Some("bootloader")) => {
            vars.insert("is-userspace".into(), json!("no"));
            eprintln!("Rebooting into bootloader OKAY");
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
