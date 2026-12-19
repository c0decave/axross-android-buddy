//! The data paths that are not the window's: terminal output, logcat over
//! the wire, the companion's JSON (messages) and the call log's rows.
//! Each as MiB/s or items/s, median of 5, on synthetic data.
//!
//! ```sh
//! cargo run --release --example bench_data
//! ```

use std::time::Instant;

fn med(mut f: impl FnMut()) -> f64 {
    let mut v: Vec<f64> = (0..5)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed().as_secs_f64()
        })
        .collect();
    v.sort_by(f64::total_cmp);
    v[2]
}

fn main() {
    println!("| path | rate |\n|---|---|");
    // terminal: 16 MiB of colored lines, as a build log or `cat` makes
    let mut text = Vec::new();
    let mut i = 0u32;
    while text.len() < 16 << 20 {
        text.extend_from_slice(
            format!(
                "\x1b[3{}mline {i} of the output\x1b[0m with some words in it, and more words\r\n",
                i % 8
            )
            .as_bytes(),
        );
        i += 1;
    }
    let s = med(|| {
        let mut t = buddy_term::Term::new(40, 120, 10_000);
        for c in text.chunks(16 * 1024) {
            t.advance(c);
        }
        std::hint::black_box(&t);
    });
    println!("| terminal, colored lines | {:.0} MiB/s |", 16.0 / s);
    // logcat -B: 300 000 entries
    let mut wire = Vec::new();
    for n in 0..300_000u32 {
        let payload = [
            &[4u8][..],
            b"ActivityManager\0",
            format!("Start proc {n} for service com.example.app/.Service\0").as_bytes(),
        ]
        .concat();
        wire.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        wire.extend_from_slice(&28u16.to_le_bytes());
        for v in [1000u32, 1001, n, 5, 0, 10000] {
            wire.extend_from_slice(&v.to_le_bytes());
        }
        wire.extend_from_slice(&payload);
    }
    let s = med(|| {
        let mut p = buddy_device::logcat::Parser::default();
        let mut out = Vec::new();
        for c in wire.chunks(64 * 1024) {
            p.feed(c, &mut out).unwrap();
            out.clear();
        }
    });
    println!(
        "| logcat parse, 300k entries | {:.0} k entries/s |",
        300.0 / s
    );
    // messages: 20 000 as the companion sends them
    let msgs: Vec<serde_json::Value> = (0..20_000u64)
        .map(|i| {
            serde_json::json!({"kind": "sms", "id": i, "date": 1_700_000_000_000u64 + i,
                "box": "inbox", "address": "+491701234567", "thread_id": i / 20,
                "body": "A message of some length, as people write them, with a few more words."})
        })
        .collect();
    let json = serde_json::to_vec(&msgs).unwrap();
    let s = med(|| {
        let v: serde_json::Value = serde_json::from_slice(&json).unwrap();
        let n = v
            .as_array()
            .unwrap()
            .iter()
            .filter_map(buddy_messages::Message::parse)
            .count();
        assert_eq!(n, 20_000);
    });
    println!(
        "| messages, JSON to Message ({} KiB) | {:.0} k messages/s |",
        json.len() / 1024,
        20.0 / s
    );
    // call log rows
    let mut rows = String::new();
    for i in 0..50_000 {
        rows.push_str(&format!(
            "Row: {i} _id={i}, date=1700000{i}, duration=34, type=1, subscription_id=1, features=0, number=+4917012345{i}, name=Some Name {i}\n"
        ));
    }
    let s = med(|| {
        std::hint::black_box(axross_android_buddy::calllog::parse_rows(&rows));
    });
    println!("| call log rows, 50k | {:.0} k rows/s |", 50.0 / s);
}
