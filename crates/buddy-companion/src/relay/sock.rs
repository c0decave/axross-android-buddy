//! Sockets that end with a reset.
//!
//! The relay's rule (PROTOCOL.md section 14, "Closing"): when the carrier or
//! a stream ends without a FIN, every socket is **aborted, never closed
//! cleanly**: the adb server must see a reset, not an end of file that looks
//! like a finished transfer. A TCP close sends a reset when the socket's
//! `SO_LINGER` is on with a zero timeout; std cannot set it yet.
//!
//! If the option cannot be set the socket would close with a FIN, which is
//! the very thing this module exists to prevent. That is never silent:
//! [`abort`] logs it and says so in its result, and the fallback is explicit
//! (the caller still closes the socket, the best that can be done, and the
//! log line names the connection that ended cleanly by accident).

use std::io;
use std::net::{TcpListener, TcpStream};

/// After this, dropping the last handle of `s` resets the connection. The
/// error is the OS's, when the option could not be set.
pub fn reset_on_close(s: &TcpStream) -> io::Result<()> {
    imp::reset_on_close(s)
}

/// Arranges the reset ([`reset_on_close`]) for a socket about to be dropped.
/// `true`: it will be a reset. `false`: the option failed, `warn` was logged
/// and the socket will end with a clean FIN (the explicit fallback: there is
/// no better one for a socket whose option cannot be set).
pub fn abort(s: &TcpStream) -> bool {
    match reset_on_close(s) {
        Ok(()) => true,
        Err(e) => {
            log::warn!(
                "relay: SO_LINGER(0) failed ({e}): this connection will end with a clean FIN, not a reset"
            );
            false
        }
    }
}

/// The least a socket's buffer is held to (a segment of the loopback is up
/// to 64 KiB).
pub const BUFFER_MIN: usize = 64 * 1024;

/// Holds the kernel's send buffer of `s` to about `window` (at least
/// [`BUFFER_MIN`]). What waits there is outside the credit (section 14,
/// "Bounds"), and a busy loopback connection grows it to megabytes by itself.
/// A failure is logged: the relay works, its bound is the looser for it.
///
/// Only the send buffer: a receive buffer made smaller on a connection that
/// is established takes back window the peer was told of, and the connection
/// can stall for a long time. The receive side is held before the handshake
/// ([`limit_listener`]).
pub fn limit_buffers(s: &TcpStream, window: u32) {
    let send = (window as usize).max(BUFFER_MIN);
    if let Err(e) = imp::set_send(s, send) {
        log::warn!("relay: the socket's send buffer could not be limited ({e})");
    }
}

/// Every connection `l` accepts from now on has a receive buffer of
/// [`BUFFER_MIN`]: the window already holds what is on its way to the
/// carrier, and what waits in front of it only delays what comes after (a
/// PONG, an OKAY).
pub fn limit_listener(l: &TcpListener) {
    if let Err(e) = imp::set_receive(l, BUFFER_MIN) {
        log::warn!("relay: the listener's receive buffer could not be limited ({e})");
    }
}

/// The receive buffer of a connection a [`limit_listener`] listener has just
/// accepted, set once more on Apple systems only. There a run held more in
/// the kernel than the limits allow (CI; which buffer is not known), and XNU
/// never takes back a window the peer was told of (`tcp_input`: the larger of
/// the space and what was advertised), so no connection can stall on it.
/// Nowhere else: the listener's limit is inherited, and see
/// [`limit_buffers`] for why not.
pub fn limit_accepted(s: &TcpStream) {
    #[cfg(target_vendor = "apple")]
    if let Err(e) = imp::set_receive_of(s, BUFFER_MIN) {
        log::warn!("relay: the socket's receive buffer could not be limited ({e})");
    }
    #[cfg(not(target_vendor = "apple"))]
    let _ = s;
}

/// The connection is over as a whole (reset, or both directions ended): a
/// socket whose peer only sent its FIN still has a peer.
pub fn is_gone(s: &TcpStream) -> bool {
    s.peer_addr().is_err()
}

#[cfg(unix)]
mod imp {
    use std::net::TcpStream;
    use std::os::fd::AsRawFd;

    pub fn reset_on_close(s: &TcpStream) -> std::io::Result<()> {
        set_linger(s.as_raw_fd())
    }

    pub fn set_send(s: &TcpStream, n: usize) -> std::io::Result<()> {
        set_buffer(s.as_raw_fd(), libc::SO_SNDBUF, n)
    }

    pub fn set_receive(l: &std::net::TcpListener, n: usize) -> std::io::Result<()> {
        set_buffer(l.as_raw_fd(), libc::SO_RCVBUF, n)
    }

    #[cfg(target_vendor = "apple")]
    pub fn set_receive_of(s: &TcpStream, n: usize) -> std::io::Result<()> {
        set_buffer(s.as_raw_fd(), libc::SO_RCVBUF, n)
    }

    fn set_buffer(fd: std::os::fd::RawFd, name: libc::c_int, n: usize) -> std::io::Result<()> {
        let v = libc::c_int::try_from(n).unwrap_or(libc::c_int::MAX);
        // SAFETY: a socket the caller holds, a pointer to an int that lives
        // through the call, and its exact size.
        let r = unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                name,
                (&v as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        if r == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    /// `SO_LINGER` {on, 0} on a descriptor; the result of the call checked.
    pub fn set_linger(fd: std::os::fd::RawFd) -> std::io::Result<()> {
        let l = libc::linger {
            l_onoff: 1,
            l_linger: 0,
        };
        // SAFETY: a descriptor given by the caller (a bad one is the call's
        // EBADF/ENOTSOCK, not undefined behaviour), a pointer to a `linger`
        // that lives through the call, and its exact size.
        let r = unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_LINGER,
                (&l as *const libc::linger).cast(),
                std::mem::size_of::<libc::linger>() as libc::socklen_t,
            )
        };
        if r == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::net::TcpStream;
    use std::os::windows::io::AsRawSocket;

    #[repr(C)]
    struct Linger {
        l_onoff: u16,
        l_linger: u16,
    }

    // (ws2_32 is linked by std's networking)
    unsafe extern "system" {
        fn setsockopt(s: usize, level: i32, name: i32, val: *const u8, len: i32) -> i32;
    }

    const SOL_SOCKET: i32 = 0xffff;
    const SO_LINGER: i32 = 0x0080;

    const SO_SNDBUF: i32 = 0x1001;
    const SO_RCVBUF: i32 = 0x1002;

    pub fn set_send(s: &TcpStream, n: usize) -> std::io::Result<()> {
        set_buffer(s.as_raw_socket(), SO_SNDBUF, n)
    }

    pub fn set_receive(l: &std::net::TcpListener, n: usize) -> std::io::Result<()> {
        set_buffer(l.as_raw_socket(), SO_RCVBUF, n)
    }

    fn set_buffer(s: std::os::windows::io::RawSocket, name: i32, n: usize) -> std::io::Result<()> {
        let v = i32::try_from(n).unwrap_or(i32::MAX);
        // SAFETY: a socket the caller holds, a pointer to an int that lives
        // through the call, and its exact size.
        let r = unsafe {
            setsockopt(
                s as usize,
                SOL_SOCKET,
                name,
                (&v as *const i32).cast(),
                std::mem::size_of::<i32>() as i32,
            )
        };
        if r == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    pub fn reset_on_close(s: &TcpStream) -> std::io::Result<()> {
        let l = Linger {
            l_onoff: 1,
            l_linger: 0,
        };
        // SAFETY: a valid socket of `s`, a pointer to a `Linger` that lives
        // through the call, and its exact size.
        let r = unsafe {
            setsockopt(
                s.as_raw_socket() as usize,
                SOL_SOCKET,
                SO_LINGER,
                (&l as *const Linger).cast(),
                std::mem::size_of::<Linger>() as i32,
            )
        };
        if r == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use std::net::TcpStream;
    pub fn reset_on_close(_s: &TcpStream) -> std::io::Result<()> {
        Err(std::io::Error::other("no SO_LINGER on this OS"))
    }
    pub fn set_send(_s: &TcpStream, _n: usize) -> std::io::Result<()> {
        Err(std::io::Error::other("no socket buffer options on this OS"))
    }
    pub fn set_receive(_l: &std::net::TcpListener, _n: usize) -> std::io::Result<()> {
        Err(std::io::Error::other("no socket buffer options on this OS"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;

    #[test]
    fn a_dropped_socket_is_a_reset_not_an_end_of_file() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        reset_on_close(&s).unwrap();
        drop(s);
        let mut b = [0u8; 4];
        let e = c.read(&mut b).expect_err("a reset, not Ok(0)");
        assert!(
            matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
            ),
            "{e:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_setsockopt_is_reported_not_swallowed() {
        use std::os::fd::AsRawFd;
        // (a descriptor that is no socket: the option cannot be set)
        let f = std::fs::File::open("/dev/null").unwrap();
        let e = imp::set_linger(f.as_raw_fd()).expect_err("ENOTSOCK");
        assert_eq!(e.raw_os_error(), Some(libc::ENOTSOCK));
        // and a valid socket succeeds
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        assert!(reset_on_close(&c).is_ok());
        assert!(abort(&c));
    }

    #[test]
    fn a_clean_close_is_an_end_of_file() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        drop(s);
        let mut b = [0u8; 4];
        assert_eq!(c.read(&mut b).unwrap(), 0);
    }
}
