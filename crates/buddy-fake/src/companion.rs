//! A fake axross companion, protocol 2 revision 3, as the phone's side of
//! `localabstract:axross-companion`: the token from the shell's `am start`,
//! the mutual HMAC handshake, the opt-ins, the consent, a JPEG stream with
//! the companion's drop policy (at most 6 queued), input and clipboard
//! recorded for the tests - and hostile modes: an impostor without the
//! token, a companion that dies after N pictures.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, bounded, select};
use ring::{digest, hmac};
use serde_json::{Value, json};

use crate::{Peer, Slot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Consent {
    /// The user allows at once.
    Auto,
    /// The user says no.
    Deny,
    /// The user does not answer.
    Never,
}

/// What the tests set and read.
#[derive(Clone, Debug)]
pub struct FakeCompanion {
    pub tokens: Vec<String>,
    pub revision: u64,
    pub screen: bool,
    pub control: bool,
    pub clipboard_optin: bool,
    pub accessibility: bool,
    pub display: (u32, u32),
    pub consent: Consent,
    /// A consent given and not used yet.
    pub consent_ready: bool,
    /// Proves nothing (does not hold the token).
    pub impostor: bool,
    pub fps: u32,
    /// The session closes after this many pictures (a crash, a kill).
    pub close_after_frames: Option<u32>,
    pub frames: Arc<Vec<Vec<u8>>>,
    pub frame_size: (u32, u32),
    pub inputs: Vec<(String, Value)>,
    pub clipboard: Option<String>,
    pub streams_started: u32,
    pub dropped: Arc<AtomicU64>,
    pub sent: Arc<AtomicU64>,
    /// The writers of authenticated sessions (for screen.state).
    pub hub: Arc<Mutex<Vec<Sender<Vec<u8>>>>>,
}

impl FakeCompanion {
    /// Everything allowed, the consent given at once, 30 pictures a second.
    pub fn new() -> FakeCompanion {
        let (w, h) = (90u32, 160u32);
        let frames: Vec<Vec<u8>> = [[220u8, 40, 40], [40, 200, 60], [40, 60, 220]]
            .iter()
            .map(|c| {
                let pic = buddy_media::Rgba {
                    width: w,
                    height: h,
                    pixels: [c[0], c[1], c[2], 255].repeat((w * h) as usize),
                };
                buddy_media::encode_jpeg(&pic, 80).unwrap()
            })
            .collect();
        FakeCompanion {
            tokens: Vec::new(),
            revision: 3,
            screen: true,
            control: true,
            clipboard_optin: true,
            accessibility: true,
            display: (1080, 1920),
            consent: Consent::Auto,
            consent_ready: false,
            impostor: false,
            fps: 30,
            close_after_frames: None,
            frames: Arc::new(frames),
            frame_size: (w, h),
            inputs: Vec::new(),
            clipboard: None,
            streams_started: 0,
            dropped: Arc::new(AtomicU64::new(0)),
            sent: Arc::new(AtomicU64::new(0)),
            hub: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl Default for FakeCompanion {
    fn default() -> Self {
        Self::new()
    }
}

pub const PACKAGE: &str = "io.github.c0decave.axross.companion";
pub const APK_PATH: &[u8] = b"/data/app/~~c==/io.github.c0decave.axross.companion-d==/base.apk";
pub const APK: &[u8] = b"PK\x03\x04 the fake companion's APK";

pub fn sha256_hex(b: &[u8]) -> String {
    digest::digest(&digest::SHA256, b)
        .as_ref()
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

fn token_id(t: &str) -> String {
    sha256_hex(t.as_bytes())[..32].to_owned()
}

fn proof(token: &str, role: &str, a: &str, b: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, token.as_bytes());
    let tag = hmac::sign(
        &key,
        format!("axross-companion-2 {role} {a} {b}").as_bytes(),
    );
    tag.as_ref().iter().map(|x| format!("{x:02x}")).collect()
}

fn nonce() -> String {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 32];
    ring::rand::SystemRandom::new().fill(&mut b).unwrap();
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn json_frame(v: &Value) -> Vec<u8> {
    let t = serde_json::to_vec(v).unwrap();
    let mut out = ((t.len() + 1) as u32).to_be_bytes().to_vec();
    out.push(1);
    out.extend_from_slice(&t);
    out
}

fn media_frame(stream: u32, pts: u64, jpeg: &[u8]) -> Vec<u8> {
    let mut out = ((1 + 14 + jpeg.len()) as u32).to_be_bytes().to_vec();
    out.push(3);
    out.extend_from_slice(&stream.to_be_bytes());
    out.push(3); // JPEG
    out.push(1); // KEY
    out.extend_from_slice(&pts.to_be_bytes());
    out.extend_from_slice(jpeg);
    out
}

/// The shell's `am start ...` reaching the companion: a token, or the
/// consent screen.
pub(crate) fn am(slot: &Slot, component: &str, token: Option<&str>) {
    let mut p = slot.phone.lock().unwrap();
    let Some(c) = p.companion.as_mut() else {
        return;
    };
    if !component.starts_with(PACKAGE) {
        return;
    }
    if component.ends_with("CompanionService") || component.ends_with("ShellStartActivity") {
        if let Some(t) = token
            && t.len() == 64
        {
            c.tokens.retain(|x| x != t);
            c.tokens.push(t.to_owned());
            if c.tokens.len() > 8 {
                c.tokens.remove(0);
            }
        }
        p.abstract_sockets.insert("axross-companion".into());
    } else if component.ends_with("ScreenCaptureActivity") {
        let ev = if !c.screen {
            Some(json!({"state": "denied", "reason": "opt_in_required"}))
        } else {
            match c.consent {
                Consent::Auto => {
                    c.consent_ready = true;
                    Some(json!({"state": "ready"}))
                }
                Consent::Deny => Some(json!({"state": "denied", "reason": "user"})),
                Consent::Never => None,
            }
        };
        if let Some(data) = ev {
            let f = json_frame(&json!({"event": "screen.state", "data": data}));
            for tx in c.hub.lock().unwrap().iter() {
                let _ = tx.try_send(f.clone());
            }
        }
    }
}

fn read_frame(s: &mut TcpStream) -> io::Result<Option<Value>> {
    let mut head = [0u8; 5];
    s.read_exact(&mut head)?;
    let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    if len == 0 || len > 16 << 20 || head[4] != 1 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut b = vec![0u8; len - 1];
    s.read_exact(&mut b)?;
    Ok(serde_json::from_slice(&b).ok())
}

fn ok(id: &Value, result: Value) -> Vec<u8> {
    json_frame(&json!({"id": id, "ok": true, "result": result}))
}

fn err(id: &Value, code: &str, data: Value) -> Vec<u8> {
    json_frame(
        &json!({"id": id, "ok": false, "error": {"code": code, "message": code, "data": data}}),
    )
}

struct Stream {
    stop: Arc<AtomicBool>,
}

/// One session, until the client leaves.
pub(crate) fn serve(peer: &mut Peer, slot: &Slot) -> io::Result<()> {
    let mut reader = peer.stream.try_clone()?;
    let writer_stream = peer.stream.try_clone()?;
    let mode = peer.mode;
    // the writer: answers and events (blocking), pictures (at most 6 queued)
    let (ctrl_tx, ctrl_rx) = bounded::<Vec<u8>>(256);
    let (media_tx, media_rx) = bounded::<Vec<u8>>(6);
    let writer = thread::spawn(move || {
        write_loop(
            Peer {
                stream: writer_stream,
                mode,
            },
            ctrl_rx,
            media_rx,
        )
    });
    let mut token: Option<String> = None;
    let mut nonces: Option<(String, String)> = None;
    let mut authed = false;
    let mut stream: Option<Stream> = None;
    let companion = || slot.phone.lock().unwrap().companion.clone().unwrap();
    let result = (|| -> io::Result<()> {
        loop {
            let Some(v) = read_frame(&mut reader)? else {
                return Ok(());
            };
            let id = v.get("id").cloned().unwrap_or(Value::Null);
            let method = v
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let params = v.get("params").cloned().unwrap_or(json!({}));
            let c = companion();
            let reply = match method.as_str() {
                "hello" => {
                    let tid = params.get("token_id").and_then(Value::as_str).unwrap_or("");
                    let cn = params
                        .get("client_nonce")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let Some(t) = c.tokens.iter().find(|t| token_id(t) == tid).cloned() else {
                        let _ = ctrl_tx.send(err(&id, "unknown_token", Value::Null));
                        return Ok(());
                    };
                    let sn = nonce();
                    let proof = if c.impostor {
                        nonce()
                    } else {
                        proof(&t, "companion", &cn, &sn)
                    };
                    token = Some(t);
                    nonces = Some((cn, sn.clone()));
                    ok(
                        &id,
                        json!({
                        "protocol": 2, "revision": c.revision, "app": "axross-android-companion",
                        "app_version": "0.2.0", "app_version_code": 200, "package": PACKAGE,
                        "android": {"sdk_int": 35, "release": "15"},
                        "capabilities": ["screen", "screen.jpeg", "screen.h264", "input", "clipboard.set"],
                        "limits": {}, "default_sms_app": false, "permissions": {},
                        "optins": {"screen": c.screen, "control": c.control, "clipboard": c.clipboard_optin},
                        "accessibility": {"enabled": c.accessibility},
                        "display": {"width": c.display.0, "height": c.display.1, "density": 420, "rotation": 0},
                        "auth": {"companion_nonce": sn, "proof": proof}}),
                    )
                }
                "auth" => {
                    let (Some(t), Some((cn, sn))) = (&token, &nonces) else {
                        let _ = ctrl_tx.send(err(&id, "bad_request", json!({"field": "method"})));
                        continue;
                    };
                    let p = params.get("proof").and_then(Value::as_str).unwrap_or("");
                    if p != proof(t, "client", sn, cn) {
                        let _ = ctrl_tx.send(err(&id, "auth_failed", Value::Null));
                        return Ok(());
                    }
                    authed = true;
                    c.hub.lock().unwrap().push(ctrl_tx.clone());
                    ok(&id, json!({}))
                }
                _ if !authed => {
                    let _ = ctrl_tx.send(err(&id, "handshake_required", Value::Null));
                    return Ok(());
                }
                "ping" => ok(&id, json!({"time": 1})),
                m if m.starts_with("screen.") && !c.screen => {
                    err(&id, "opt_in_required", json!({"optin": "screen"}))
                }
                m if m.starts_with("input.") && !c.control => {
                    err(&id, "opt_in_required", json!({"optin": "control"}))
                }
                m if m.starts_with("input.") && !c.accessibility => {
                    err(&id, "service_disabled", json!({"service": "accessibility"}))
                }
                "clipboard.set" if !c.clipboard_optin => {
                    err(&id, "opt_in_required", json!({"optin": "clipboard"}))
                }
                "screen.prepare" => ok(
                    &id,
                    json!({"consent": if c.consent_ready { "granted" } else { "needed" }}),
                ),
                "screen.start" => {
                    if stream.is_some() {
                        err(&id, "busy", Value::Null)
                    } else if !c.consent_ready {
                        err(&id, "consent_required", Value::Null)
                    } else {
                        let sid = {
                            let mut p = slot.phone.lock().unwrap();
                            let cc = p.companion.as_mut().unwrap();
                            cc.consent_ready = false;
                            cc.streams_started += 1;
                            cc.streams_started
                        };
                        let stop = Arc::new(AtomicBool::new(false));
                        stream = Some(Stream { stop: stop.clone() });
                        let fps = params
                            .get("max_fps")
                            .and_then(Value::as_u64)
                            .unwrap_or(30)
                            .min(c.fps as u64)
                            .max(1);
                        let _ = ctrl_tx.send(ok(&id, json!({"stream": sid})));
                        let _ = ctrl_tx.send(json_frame(&json!({"event": "screen.format", "data": {
                            "stream": sid, "codec": "jpeg", "width": c.frame_size.0, "height": c.frame_size.1, "rotation": 0}})));
                        let (mtx, frames, close_after, dropped, sent) = (
                            media_tx.clone(),
                            c.frames.clone(),
                            c.close_after_frames,
                            c.dropped.clone(),
                            c.sent.clone(),
                        );
                        let shut = peer.stream.try_clone()?;
                        thread::spawn(move || {
                            let mut n = 0u64;
                            while !stop.load(Ordering::SeqCst) {
                                let f = media_frame(
                                    sid,
                                    n * 1_000_000 / fps,
                                    &frames[n as usize % frames.len()],
                                );
                                match mtx.try_send(f) {
                                    Ok(()) => {
                                        sent.fetch_add(1, Ordering::Relaxed);
                                    }
                                    Err(crossbeam_channel::TrySendError::Full(_)) => {
                                        dropped.fetch_add(1, Ordering::Relaxed);
                                    }
                                    Err(_) => break,
                                }
                                n += 1;
                                if close_after.is_some_and(|max| n >= max as u64) {
                                    // the companion dies
                                    let _ = shut.shutdown(Shutdown::Both);
                                    break;
                                }
                                thread::sleep(Duration::from_millis(1000 / fps));
                            }
                        });
                        continue;
                    }
                }
                "screen.stop" => {
                    if let Some(s) = stream.take() {
                        s.stop.store(true, Ordering::SeqCst);
                    }
                    let f = json_frame(
                        &json!({"event": "screen.state", "data": {"state": "stopped", "reason": "client"}}),
                    );
                    for tx in c.hub.lock().unwrap().iter() {
                        let _ = tx.try_send(f.clone());
                    }
                    ok(&id, json!({}))
                }
                "screen.keyframe" => ok(&id, json!({})),
                m if m.starts_with("input.") || m == "clipboard.set" => {
                    let mut p = slot.phone.lock().unwrap();
                    let cc = p.companion.as_mut().unwrap();
                    if m == "clipboard.set" {
                        cc.clipboard = params
                            .get("text")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                    }
                    cc.inputs.push((m.to_owned(), params.clone()));
                    ok(&id, json!({}))
                }
                _ => err(&id, "unknown_method", Value::Null),
            };
            if ctrl_tx.send(reply).is_err() {
                return Ok(());
            }
        }
    })();
    if let Some(s) = stream.take() {
        s.stop.store(true, Ordering::SeqCst);
    }
    {
        let c = companion();
        c.hub
            .lock()
            .unwrap()
            .retain(|tx| !tx.same_channel(&ctrl_tx));
    }
    drop(ctrl_tx);
    drop(media_tx);
    let _ = writer.join();
    let _ = peer.stream.shutdown(Shutdown::Both);
    result
}

fn write_loop(mut peer: Peer, ctrl: Receiver<Vec<u8>>, media: Receiver<Vec<u8>>) {
    loop {
        let f = select! {
            recv(ctrl) -> f => match f { Ok(f) => f, Err(_) => return },
            recv(media) -> f => match f { Ok(f) => f, Err(_) => continue },
        };
        if peer.send(&f).is_err() {
            return;
        }
        let _ = peer.stream.flush();
    }
}
