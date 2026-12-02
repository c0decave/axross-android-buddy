//! Serial modem ports of this computer: a phone in modem or diag USB mode,
//! USB LTE/5G modems (`/dev/ttyACM*`, `/dev/ttyUSB*`, macOS
//! `/dev/cu.usbmodem*`, Windows `COMn`). Raw termios on Unix and Win32
//! calls on Windows - no serial crate.
//!
//! The port is opened exclusively (TIOCEXCL where there is one, and an
//! advisory lock; a share mode of 0 on Windows): two readers would split
//! the answers between them. Every read and write has a deadline.

use std::time::Duration;

use crate::link::{Link, LinkError};
use crate::vendor::Vendor;

/// The most ports listed.
pub const MAX_PORTS: usize = 256;

/// One port as listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortInfo {
    /// `/dev/ttyUSB2`, `COM7`.
    pub path: String,
    /// What it is, as far as the system says (USB product, interface).
    pub description: String,
    /// USB vendor and product id, where known.
    pub usb: Option<(u16, u16)>,
    pub vendor: Option<Vendor>,
}

/// How a port is set up (8N1 always).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub baud: u32,
    /// RTS/CTS hardware flow control.
    pub rts_cts: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            baud: 115_200,
            rts_cts: false,
        }
    }
}

/// The rates a port can be opened with here.
pub fn rates() -> &'static [u32] {
    imp::RATES
}

/// The serial ports there are (on a worker: it reads the system's lists).
pub fn ports() -> Vec<PortInfo> {
    let mut v = imp::ports();
    v.sort_by_key(|a| natural(&a.path));
    v.dedup_by(|a, b| a.path == b.path);
    v.truncate(MAX_PORTS);
    v
}

/// A sort key that puts `ttyUSB2` before `ttyUSB10`.
fn natural(s: &str) -> (String, u64) {
    let digits = s.len() - s.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let (head, tail) = s.split_at(s.len() - digits);
    (head.to_owned(), tail.parse().unwrap_or(0))
}

/// An open serial port.
pub struct SerialLink {
    inner: imp::Port,
    path: String,
    baud: u32,
}

impl SerialLink {
    /// Opens `path` exclusively with `s`.
    pub fn open(path: &str, s: &Settings) -> Result<SerialLink, LinkError> {
        if !rates().contains(&s.baud) {
            return Err(LinkError::Io(format!(
                "{} baud is not a rate this program opens a port with",
                s.baud
            )));
        }
        let inner = imp::Port::open(path, s)?;
        Ok(SerialLink {
            inner,
            path: path.to_owned(),
            baud: s.baud,
        })
    }
}

impl Link for SerialLink {
    fn write_all(&mut self, b: &[u8], wait: Duration) -> Result<(), LinkError> {
        self.inner.write_all(b, wait)
    }
    fn read(&mut self, buf: &mut [u8], wait: Duration) -> Result<usize, LinkError> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.inner.read(buf, wait)
    }
    fn describe(&self) -> String {
        format!("{} at {}", self.path, self.baud)
    }
}

#[cfg(unix)]
mod imp {
    use std::ffi::CString;
    use std::time::{Duration, Instant};

    use super::{PortInfo, Settings};
    use crate::link::LinkError;

    #[cfg(target_os = "linux")]
    pub const RATES: &[u32] = &[
        9600, 19_200, 38_400, 57_600, 115_200, 230_400, 460_800, 921_600, 3_000_000, 4_000_000,
    ];
    #[cfg(not(target_os = "linux"))]
    pub const RATES: &[u32] = &[9600, 19_200, 38_400, 57_600, 115_200, 230_400];

    fn speed(baud: u32) -> Option<libc::speed_t> {
        Some(match baud {
            9600 => libc::B9600,
            19_200 => libc::B19200,
            38_400 => libc::B38400,
            57_600 => libc::B57600,
            115_200 => libc::B115200,
            230_400 => libc::B230400,
            #[cfg(target_os = "linux")]
            460_800 => libc::B460800,
            #[cfg(target_os = "linux")]
            921_600 => libc::B921600,
            #[cfg(target_os = "linux")]
            3_000_000 => libc::B3000000,
            #[cfg(target_os = "linux")]
            4_000_000 => libc::B4000000,
            _ => return None,
        })
    }

    fn errno() -> i32 {
        std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
    }

    fn os_text(e: i32) -> String {
        std::io::Error::from_raw_os_error(e).to_string()
    }

    /// The milliseconds left until `until`, for poll.
    fn left_ms(until: Instant) -> i32 {
        let left = until.saturating_duration_since(Instant::now());
        // (rounded up: a wait of 0.4 ms is not a poll of 0)
        let ms = left.as_micros().div_ceil(1000);
        ms.min(i32::MAX as u128) as i32
    }

    pub struct Port {
        fd: libc::c_int,
    }

    impl Drop for Port {
        fn drop(&mut self) {
            // SAFETY: the descriptor is ours, closed once
            unsafe {
                libc::close(self.fd);
            }
        }
    }

    impl Port {
        pub fn open(path: &str, s: &Settings) -> Result<Port, LinkError> {
            if !path.starts_with("/dev/")
                || path.contains("/../")
                || path.ends_with("/..")
                || path.contains('\0')
            {
                return Err(LinkError::Io(format!(
                    "{path} is not a device: only ports under /dev are opened"
                )));
            }
            let Some(sp) = speed(s.baud) else {
                return Err(LinkError::Io(format!("{} baud is not supported", s.baud)));
            };
            let c = CString::new(path).map_err(|_| LinkError::Io("a NUL in the path".into()))?;
            // SAFETY: a NUL-terminated path; the flags are libc's
            let fd = unsafe {
                libc::open(
                    c.as_ptr(),
                    libc::O_RDWR | libc::O_NOCTTY | libc::O_NONBLOCK | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                let e = errno();
                return Err(LinkError::Io(match e {
                    libc::ENOENT | libc::ENXIO | libc::ENODEV => format!("{path}: no such port"),
                    libc::EACCES | libc::EPERM => format!(
                        "{path}: no permission (on Linux the user needs the dialout or uucp group)"
                    ),
                    libc::EBUSY => format!("{path} is in use by another program"),
                    _ => format!("{path}: {}", os_text(e)),
                }));
            }
            let port = Port { fd };
            // SAFETY: a valid descriptor
            if unsafe { libc::isatty(fd) } != 1 {
                return Err(LinkError::Io(format!("{path} is not a serial port")));
            }
            // exclusive: no second open (root may still open it: the lock
            // below holds for programs that look)
            #[cfg(target_os = "linux")]
            // SAFETY: TIOCEXCL takes no argument
            unsafe {
                libc::ioctl(fd, libc::TIOCEXCL);
            }
            // SAFETY: a valid descriptor
            if unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                let e = errno();
                if e == libc::EWOULDBLOCK || e == libc::EAGAIN {
                    return Err(LinkError::Io(format!(
                        "{path} is in use by another program"
                    )));
                }
                if !(e == libc::ENOTSUP
                    || e == libc::EOPNOTSUPP
                    || e == libc::EINVAL
                    || e == libc::ENOLCK)
                {
                    return Err(LinkError::Io(format!("{path}: lock: {}", os_text(e))));
                }
            }
            // SAFETY: zeroed termios is a valid value to be filled by tcgetattr
            let mut t: libc::termios = unsafe { std::mem::zeroed() };
            // SAFETY: a valid descriptor and termios
            if unsafe { libc::tcgetattr(fd, &mut t) } != 0 {
                return Err(LinkError::Io(format!(
                    "{path}: not a serial port ({})",
                    os_text(errno())
                )));
            }
            // SAFETY: a termios read above
            unsafe { libc::cfmakeraw(&mut t) };
            t.c_cflag |= libc::CLOCAL | libc::CREAD;
            t.c_cflag &= !(libc::CSIZE | libc::PARENB | libc::CSTOPB);
            t.c_cflag |= libc::CS8;
            if s.rts_cts {
                t.c_cflag |= libc::CRTSCTS;
            } else {
                t.c_cflag &= !libc::CRTSCTS;
            }
            t.c_cc[libc::VMIN] = 0;
            t.c_cc[libc::VTIME] = 0;
            // SAFETY: a valid termios and a speed constant
            if unsafe { libc::cfsetspeed(&mut t, sp) } != 0 {
                return Err(LinkError::Io(format!("{path}: {} baud refused", s.baud)));
            }
            // SAFETY: a valid descriptor and termios
            if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &t) } != 0 {
                return Err(LinkError::Io(format!(
                    "{path}: the port's settings: {}",
                    os_text(errno())
                )));
            }
            // (what was there before is not an answer to us)
            // SAFETY: a valid descriptor
            unsafe { libc::tcflush(fd, libc::TCIFLUSH) };
            Ok(port)
        }

        pub fn read(&mut self, buf: &mut [u8], wait: Duration) -> Result<usize, LinkError> {
            let until = Instant::now() + wait;
            loop {
                let mut p = libc::pollfd {
                    fd: self.fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: one valid pollfd
                let r = unsafe { libc::poll(&mut p, 1, left_ms(until)) };
                if r == 0 {
                    return Ok(0);
                }
                if r < 0 {
                    let e = errno();
                    if e == libc::EINTR {
                        if Instant::now() >= until {
                            return Ok(0);
                        }
                        continue;
                    }
                    return Err(LinkError::Io(format!("poll: {}", os_text(e))));
                }
                if p.revents & libc::POLLNVAL != 0 {
                    return Err(LinkError::Io("the port's descriptor is not valid".into()));
                }
                if p.revents & libc::POLLIN != 0 {
                    // SAFETY: buf is writable for its length
                    let n = unsafe {
                        libc::read(self.fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len())
                    };
                    if n > 0 {
                        return Ok(n as usize);
                    }
                    if n == 0 {
                        return Err(LinkError::Closed("the port hung up".into()));
                    }
                    let e = errno();
                    match e {
                        libc::EAGAIN | libc::EINTR => {
                            if Instant::now() >= until {
                                return Ok(0);
                            }
                            continue;
                        }
                        libc::EIO | libc::ENXIO | libc::ENODEV => {
                            return Err(LinkError::Closed("the port went away".into()));
                        }
                        _ => return Err(LinkError::Io(format!("read: {}", os_text(e)))),
                    }
                }
                if p.revents & (libc::POLLHUP | libc::POLLERR) != 0 {
                    return Err(LinkError::Closed("the port hung up".into()));
                }
                if Instant::now() >= until {
                    return Ok(0);
                }
            }
        }

        pub fn write_all(&mut self, mut b: &[u8], wait: Duration) -> Result<(), LinkError> {
            let until = Instant::now() + wait;
            while !b.is_empty() {
                // SAFETY: b is readable for its length
                let n = unsafe { libc::write(self.fd, b.as_ptr() as *const libc::c_void, b.len()) };
                if n > 0 {
                    b = &b[n as usize..];
                    continue;
                }
                let e = if n == 0 { libc::EAGAIN } else { errno() };
                match e {
                    libc::EINTR => continue,
                    libc::EAGAIN => {
                        if Instant::now() >= until {
                            return Err(LinkError::Io(
                                "the port took nothing in time (flow control?)".into(),
                            ));
                        }
                        let mut p = libc::pollfd {
                            fd: self.fd,
                            events: libc::POLLOUT,
                            revents: 0,
                        };
                        // SAFETY: one valid pollfd
                        let r = unsafe { libc::poll(&mut p, 1, left_ms(until)) };
                        if r > 0 && p.revents & (libc::POLLHUP | libc::POLLERR) != 0 {
                            return Err(LinkError::Closed("the port hung up".into()));
                        }
                    }
                    libc::EIO | libc::ENXIO | libc::ENODEV | libc::EPIPE => {
                        return Err(LinkError::Closed("the port went away".into()));
                    }
                    _ => return Err(LinkError::Io(format!("write: {}", os_text(e)))),
                }
            }
            Ok(())
        }
    }

    /// A small file of the system, read bounded.
    #[cfg(target_os = "linux")]
    fn small(path: &std::path::Path) -> Option<String> {
        use std::io::Read;
        let f = std::fs::File::open(path).ok()?;
        let mut s = String::new();
        f.take(256).read_to_string(&mut s).ok()?;
        let s = s.trim();
        (!s.is_empty()).then(|| s.chars().filter(|c| !c.is_control()).collect())
    }

    #[cfg(target_os = "linux")]
    fn usb_facts(name: &str) -> (String, Option<(u16, u16)>) {
        use std::path::PathBuf;
        let dev = PathBuf::from(format!("/sys/class/tty/{name}/device"));
        let Ok(mut at) = std::fs::canonicalize(&dev) else {
            return (String::new(), None);
        };
        let mut interface = small(&at.join("interface"));
        for _ in 0..5 {
            if interface.is_none() {
                interface = small(&at.join("interface"));
            }
            if let (Some(v), Some(p)) = (small(&at.join("idVendor")), small(&at.join("idProduct")))
            {
                let ids = u16::from_str_radix(&v, 16)
                    .ok()
                    .zip(u16::from_str_radix(&p, 16).ok());
                let product = small(&at.join("product"));
                let maker = small(&at.join("manufacturer"));
                let mut d: Vec<String> = Vec::new();
                d.extend(maker);
                d.extend(product);
                if let Some(i) = interface {
                    d.push(format!("({i})"));
                }
                return (d.join(" "), ids);
            }
            if !at.pop() {
                break;
            }
        }
        (interface.unwrap_or_default(), None)
    }

    #[cfg(target_os = "linux")]
    pub fn ports() -> Vec<PortInfo> {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir("/dev") else {
            return out;
        };
        for e in rd.flatten().take(10_000) {
            let name = e.file_name().to_string_lossy().into_owned();
            if !(name.starts_with("ttyACM") || name.starts_with("ttyUSB")) {
                continue;
            }
            if out.len() >= super::MAX_PORTS {
                break;
            }
            let (description, usb) = usb_facts(&name);
            out.push(PortInfo {
                path: format!("/dev/{name}"),
                description,
                usb,
                vendor: usb.and_then(|(v, _)| crate::vendor::from_usb(v)),
            });
        }
        out
    }

    #[cfg(not(target_os = "linux"))]
    pub fn ports() -> Vec<PortInfo> {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir("/dev") else {
            return out;
        };
        for e in rd.flatten().take(10_000) {
            let name = e.file_name().to_string_lossy().into_owned();
            let kind = if name.starts_with("cu.usbmodem") {
                "USB modem"
            } else if name.starts_with("cu.usbserial") || name.starts_with("cu.wchusbserial") {
                "USB serial adapter"
            } else {
                continue;
            };
            if out.len() >= super::MAX_PORTS {
                break;
            }
            out.push(PortInfo {
                path: format!("/dev/{name}"),
                description: kind.to_owned(),
                usb: None,
                vendor: None,
            });
        }
        out
    }
}

#[cfg(windows)]
mod imp {
    use std::time::Duration;

    use windows_sys::Win32::Devices::Communication::{
        COMMTIMEOUTS, DCB, GetCommState, NOPARITY, ONESTOPBIT, PURGE_RXABORT, PURGE_RXCLEAR,
        PURGE_TXABORT, PURGE_TXCLEAR, PurgeComm, SetCommState, SetCommTimeouts,
    };
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_BAD_COMMAND, ERROR_FILE_NOT_FOUND,
        ERROR_GEN_FAILURE, ERROR_NO_MORE_ITEMS, ERROR_OPERATION_ABORTED, ERROR_SHARING_VIOLATION,
        ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, OPEN_EXISTING, ReadFile, WriteFile,
    };
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, RegCloseKey, RegEnumValueW, RegOpenKeyExW,
    };

    use super::{PortInfo, Settings};
    use crate::link::LinkError;

    pub const RATES: &[u32] = &[
        9600, 19_200, 38_400, 57_600, 115_200, 230_400, 460_800, 921_600, 3_000_000, 4_000_000,
    ];

    const MAXDWORD: u32 = u32::MAX;

    /// The number of a `COMn` name (`\\.\COMn` taken too), 1..=255.
    pub fn com_number(path: &str) -> Option<u32> {
        let p = path.strip_prefix(r"\\.\").unwrap_or(path);
        let digits = p.get(3..)?;
        if !p.get(..3)?.eq_ignore_ascii_case("COM")
            || digits.is_empty()
            || digits.len() > 3
            || !digits.bytes().all(|c| c.is_ascii_digit())
        {
            return None;
        }
        let n: u32 = digits.parse().ok()?;
        (1..=255).contains(&n).then_some(n)
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub struct Port {
        h: HANDLE,
    }

    // (the handle is used by one thread at a time: the Link's owner)
    unsafe impl Send for Port {}

    impl Drop for Port {
        fn drop(&mut self) {
            // SAFETY: our handle, closed once
            unsafe {
                CloseHandle(self.h);
            }
        }
    }

    fn gone(e: u32) -> bool {
        matches!(
            e,
            ERROR_OPERATION_ABORTED | ERROR_BAD_COMMAND | ERROR_GEN_FAILURE | ERROR_ACCESS_DENIED
        )
    }

    impl Port {
        pub fn open(path: &str, s: &Settings) -> Result<Port, LinkError> {
            let Some(n) = com_number(path) else {
                return Err(LinkError::Io(format!(
                    "{path} is not a COM port name (COM1 to COM255)"
                )));
            };
            let name = wide(&format!(r"\\.\COM{n}"));
            // SAFETY: a NUL-terminated wide name; no security attributes,
            // no template
            let h = unsafe {
                CreateFileW(
                    name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                )
            };
            if h == INVALID_HANDLE_VALUE {
                // SAFETY: no arguments
                let e = unsafe { GetLastError() };
                return Err(LinkError::Io(match e {
                    ERROR_FILE_NOT_FOUND => format!("COM{n}: no such port"),
                    ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION => {
                        format!("COM{n} is in use by another program")
                    }
                    _ => format!("COM{n}: error {e}"),
                }));
            }
            let port = Port { h };
            // SAFETY: DCB is plain data; zeroed is a valid start
            let mut dcb: DCB = unsafe { std::mem::zeroed() };
            dcb.DCBlength = std::mem::size_of::<DCB>() as u32;
            // SAFETY: a valid handle and DCB
            if unsafe { GetCommState(h, &mut dcb) } == 0 {
                return Err(LinkError::Io(format!("COM{n} is not a serial port")));
            }
            dcb.BaudRate = s.baud;
            dcb.ByteSize = 8;
            dcb.Parity = NOPARITY;
            dcb.StopBits = ONESTOPBIT;
            // the bit field (winbase.h): fBinary 0, fParity 1,
            // fOutxCtsFlow 2, fOutxDsrFlow 3, fDtrControl 4-5,
            // fDsrSensitivity 6, fTXContinueOnXoff 7, fOutX 8, fInX 9,
            // fErrorChar 10, fNull 11, fRtsControl 12-13, fAbortOnError 14
            let mut b = dcb._bitfield & !0x7fff;
            b |= 1; // fBinary
            b |= 1 << 4; // DTR_CONTROL_ENABLE
            if s.rts_cts {
                b |= 1 << 2; // fOutxCtsFlow
                b |= 2 << 12; // RTS_CONTROL_HANDSHAKE
            } else {
                b |= 1 << 12; // RTS_CONTROL_ENABLE
            }
            dcb._bitfield = b;
            // SAFETY: a valid handle and DCB
            if unsafe { SetCommState(h, &dcb) } == 0 {
                return Err(LinkError::Io(format!(
                    "COM{n} does not take {} baud",
                    s.baud
                )));
            }
            // SAFETY: a valid handle
            unsafe {
                PurgeComm(
                    h,
                    PURGE_RXABORT | PURGE_RXCLEAR | PURGE_TXABORT | PURGE_TXCLEAR,
                );
            }
            Ok(port)
        }

        fn timeouts(&self, read_ms: u32, write_ms: u32) -> Result<(), LinkError> {
            let t = if read_ms == 0 {
                // (at once, with what is there)
                COMMTIMEOUTS {
                    ReadIntervalTimeout: MAXDWORD,
                    ReadTotalTimeoutMultiplier: 0,
                    ReadTotalTimeoutConstant: 0,
                    WriteTotalTimeoutMultiplier: 0,
                    WriteTotalTimeoutConstant: write_ms,
                }
            } else {
                // (at once when bytes are there, else at the first byte,
                // else after read_ms)
                COMMTIMEOUTS {
                    ReadIntervalTimeout: MAXDWORD,
                    ReadTotalTimeoutMultiplier: MAXDWORD,
                    ReadTotalTimeoutConstant: read_ms,
                    WriteTotalTimeoutMultiplier: 0,
                    WriteTotalTimeoutConstant: write_ms,
                }
            };
            // SAFETY: a valid handle and COMMTIMEOUTS
            if unsafe { SetCommTimeouts(self.h, &t) } == 0 {
                // SAFETY: no arguments
                let e = unsafe { GetLastError() };
                return Err(if gone(e) {
                    LinkError::Closed("the port went away".into())
                } else {
                    LinkError::Io(format!("the port's timeouts: error {e}"))
                });
            }
            Ok(())
        }

        fn ms(d: Duration) -> u32 {
            d.as_millis().min((MAXDWORD - 2) as u128) as u32
        }

        pub fn read(&mut self, buf: &mut [u8], wait: Duration) -> Result<usize, LinkError> {
            self.timeouts(Self::ms(wait), 1000)?;
            let want = buf.len().min(1 << 20) as u32;
            let mut got = 0u32;
            // SAFETY: buf is writable for `want` bytes; no overlapped I/O
            let ok = unsafe {
                ReadFile(
                    self.h,
                    buf.as_mut_ptr(),
                    want,
                    &mut got,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                // SAFETY: no arguments
                let e = unsafe { GetLastError() };
                return Err(if gone(e) {
                    LinkError::Closed("the port went away".into())
                } else {
                    LinkError::Io(format!("read: error {e}"))
                });
            }
            Ok(got as usize)
        }

        pub fn write_all(&mut self, mut b: &[u8], wait: Duration) -> Result<(), LinkError> {
            self.timeouts(0, Self::ms(wait).max(1))?;
            while !b.is_empty() {
                let want = b.len().min(1 << 20) as u32;
                let mut put = 0u32;
                // SAFETY: b is readable for `want` bytes; no overlapped I/O
                let ok =
                    unsafe { WriteFile(self.h, b.as_ptr(), want, &mut put, std::ptr::null_mut()) };
                if ok == 0 {
                    // SAFETY: no arguments
                    let e = unsafe { GetLastError() };
                    return Err(if gone(e) {
                        LinkError::Closed("the port went away".into())
                    } else {
                        LinkError::Io(format!("write: error {e}"))
                    });
                }
                if put == 0 {
                    return Err(LinkError::Io(
                        "the port took nothing in time (flow control?)".into(),
                    ));
                }
                b = &b[put as usize..];
            }
            Ok(())
        }
    }

    fn describe(device: &str) -> String {
        let d = device.rsplit('\\').next().unwrap_or(device);
        let u = d.to_ascii_uppercase();
        let kind = if u.starts_with("USBSER") {
            "USB modem (CDC ACM)"
        } else if u.contains("QCUSB") || u.contains("QCOM") {
            "Qualcomm USB modem"
        } else if u.starts_with("SILABSER") || u.starts_with("VCP") || u.starts_with("PROLIFIC") {
            "USB serial adapter"
        } else if u.starts_with("SERIAL") {
            "Serial port"
        } else {
            ""
        };
        if kind.is_empty() {
            d.to_owned()
        } else {
            format!("{kind} ({d})")
        }
    }

    pub fn ports() -> Vec<PortInfo> {
        let mut out = Vec::new();
        let sub = wide(r"HARDWARE\DEVICEMAP\SERIALCOMM");
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: a NUL-terminated key name; key is written on success
        if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub.as_ptr(), 0, KEY_READ, &mut key) }
            != ERROR_SUCCESS
        {
            return out;
        }
        for i in 0..super::MAX_PORTS as u32 {
            let mut name = [0u16; 256];
            let mut name_len = name.len() as u32;
            let mut data = [0u8; 512];
            let mut data_len = data.len() as u32;
            let mut ty = 0u32;
            // SAFETY: buffers with their lengths given; no reserved pointer
            let r = unsafe {
                RegEnumValueW(
                    key,
                    i,
                    name.as_mut_ptr(),
                    &mut name_len,
                    std::ptr::null(),
                    &mut ty,
                    data.as_mut_ptr(),
                    &mut data_len,
                )
            };
            if r == ERROR_NO_MORE_ITEMS {
                break;
            }
            if r != ERROR_SUCCESS || ty != REG_SZ {
                continue;
            }
            let units: Vec<u16> = data[..(data_len as usize).min(data.len())]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .take_while(|&u| u != 0)
                .collect();
            let port = String::from_utf16_lossy(&units);
            if com_number(&port).is_none() {
                continue;
            }
            let device = String::from_utf16_lossy(&name[..(name_len as usize).min(name.len())]);
            out.push(PortInfo {
                path: port,
                description: describe(&device),
                usb: None,
                vendor: None,
            });
        }
        // SAFETY: the key opened above
        unsafe {
            RegCloseKey(key);
        }
        out
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::time::Instant;

    /// A pseudo-terminal: the master (the fake modem's end) and the
    /// slave's path (the port).
    fn pty() -> (std::fs::File, String) {
        // SAFETY: plain libc calls on a descriptor we own
        unsafe {
            let m = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
            assert!(m >= 0);
            assert_eq!(libc::grantpt(m), 0);
            assert_eq!(libc::unlockpt(m), 0);
            let mut buf = [0 as libc::c_char; 128];
            assert_eq!(libc::ptsname_r(m, buf.as_mut_ptr(), buf.len()), 0);
            let path = std::ffi::CStr::from_ptr(buf.as_ptr())
                .to_string_lossy()
                .into_owned();
            (std::fs::File::from(OwnedFd::from_raw_fd(m)), path)
        }
    }

    fn read_until(l: &mut SerialLink, want: &[u8]) -> Vec<u8> {
        let t = Instant::now();
        let mut got = Vec::new();
        let mut b = [0u8; 64];
        while !got.windows(want.len()).any(|w| w == want) {
            assert!(t.elapsed() < Duration::from_secs(10), "got {got:?}");
            let n = l.read(&mut b, Duration::from_millis(200)).unwrap();
            got.extend_from_slice(&b[..n]);
        }
        got
    }

    #[test]
    fn a_command_and_its_answer() {
        let (mut master, path) = pty();
        let mut l = SerialLink::open(&path, &Settings::default()).unwrap();
        assert!(l.describe().contains("at 115200"));
        let mut answer = master.try_clone().unwrap();
        let fake = std::thread::spawn(move || {
            let mut got = Vec::new();
            let mut b = [0u8; 64];
            while !got.ends_with(b"\r") {
                let n = master.read(&mut b).unwrap();
                got.extend_from_slice(&b[..n]);
            }
            answer.write_all(b"\r\nOK\r\n").unwrap();
            (got, master)
        });
        l.write_all(b"AT\r", Duration::from_secs(2)).unwrap();
        let got = read_until(&mut l, b"OK\r\n");
        assert_eq!(got, b"\r\nOK\r\n");
        let (sent, _master) = fake.join().unwrap();
        // raw: no echo, no CR translation either way
        assert_eq!(sent, b"AT\r");
    }

    #[test]
    fn a_silent_port_returns_within_the_wait() {
        let (_master, path) = pty();
        let mut l = SerialLink::open(&path, &Settings::default()).unwrap();
        let mut b = [0u8; 16];
        let t = Instant::now();
        assert_eq!(l.read(&mut b, Duration::from_millis(200)).unwrap(), 0);
        let took = t.elapsed();
        assert!(took >= Duration::from_millis(150), "{took:?}");
        // (generous: a loaded machine)
        assert!(took < Duration::from_secs(3), "{took:?}");
    }

    #[test]
    fn a_port_is_opened_once() {
        let (_master, path) = pty();
        let _l = SerialLink::open(&path, &Settings::default()).unwrap();
        let second = SerialLink::open(&path, &Settings::default());
        assert!(second.is_err(), "a second open must be refused");
    }

    #[test]
    fn a_hangup_ends_the_link() {
        let (master, path) = pty();
        let mut l = SerialLink::open(&path, &Settings::default()).unwrap();
        drop(master);
        let mut b = [0u8; 16];
        let t = Instant::now();
        loop {
            match l.read(&mut b, Duration::from_millis(200)) {
                Err(LinkError::Closed(_)) => break,
                Ok(0) => assert!(t.elapsed() < Duration::from_secs(5), "no hangup seen"),
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn only_devices_and_known_rates() {
        for p in ["/tmp/x", "relative", "/dev/../etc/passwd", "/dev/x\0y"] {
            assert!(SerialLink::open(p, &Settings::default()).is_err(), "{p}");
        }
        let s = Settings {
            baud: 12_345,
            rts_cts: false,
        };
        assert!(SerialLink::open("/dev/ttyUSB0", &s).is_err());
        // a device that is not a port
        assert!(SerialLink::open("/dev/null", &Settings::default()).is_err());
    }

    #[test]
    fn ports_are_bounded_and_sorted() {
        let v = ports();
        assert!(v.len() <= MAX_PORTS);
        assert!(natural("/dev/ttyUSB2") < natural("/dev/ttyUSB10"));
    }
}
