//! Sockets that end with a reset.
//!
//! The relay's rule (PROTOCOL.md section 14, "Closing"): when the carrier or
//! a stream ends without a FIN, every socket is **aborted, never closed
//! cleanly**: the adb server must see a reset, not an end of file that looks
//! like a finished transfer. A TCP close sends a reset when the socket's
//! `SO_LINGER` is on with a zero timeout; std cannot set it yet.

use std::net::TcpStream;

/// After this, dropping the last handle of `s` resets the connection.
pub fn reset_on_close(s: &TcpStream) {
    imp::reset_on_close(s);
}

#[cfg(unix)]
mod imp {
    use std::net::TcpStream;
    use std::os::fd::AsRawFd;

    pub fn reset_on_close(s: &TcpStream) {
        let l = libc::linger {
            l_onoff: 1,
            l_linger: 0,
        };
        // SAFETY: a valid socket descriptor of `s`, a pointer to a `linger`
        // that lives through the call, and its exact size.
        unsafe {
            libc::setsockopt(
                s.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_LINGER,
                (&l as *const libc::linger).cast(),
                std::mem::size_of::<libc::linger>() as libc::socklen_t,
            );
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

    pub fn reset_on_close(s: &TcpStream) {
        let l = Linger {
            l_onoff: 1,
            l_linger: 0,
        };
        // SAFETY: a valid socket of `s`, a pointer to a `Linger` that lives
        // through the call, and its exact size.
        unsafe {
            setsockopt(
                s.as_raw_socket() as usize,
                SOL_SOCKET,
                SO_LINGER,
                (&l as *const Linger).cast(),
                std::mem::size_of::<Linger>() as i32,
            );
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use std::net::TcpStream;
    pub fn reset_on_close(_s: &TcpStream) {}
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
        reset_on_close(&s);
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
