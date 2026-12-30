//! The fake adbd answers a stream's first bytes, however soon they come.

use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use buddy_fake::adbd::{FakeAdbd, Greeting};
use buddy_fake::adbwire::{self, Packet};

/// A WRTE sent the moment the OKAY is read must find its stream (it was once
/// answered with CLSE, and the service's answer was lost).
#[test]
fn a_write_right_after_the_okay_finds_its_stream() {
    let services = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = services.local_addr().unwrap();
    let adbd = FakeAdbd::start(
        Greeting::Cnxn,
        Arc::new(move |_: &[u8]| TcpStream::connect(at)),
    )
    .unwrap();
    adbd.set_after_okay(Duration::from_millis(300));
    let mut c = TcpStream::connect(adbd.addr()).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let send = |c: &mut TcpStream, command, arg0, arg1, data: &[u8]| {
        std::io::Write::write_all(c, &Packet::new(command, arg0, arg1, data).encode()).unwrap();
    };
    send(
        &mut c,
        adbwire::CNXN,
        adbwire::VERSION,
        adbwire::MAXDATA,
        b"host::\0",
    );
    assert_eq!(adbwire::read_packet(&mut c).unwrap().command, adbwire::CNXN);
    send(&mut c, adbwire::OPEN, 7, 0, b"shell:\0");
    let okay = adbwire::read_packet(&mut c).unwrap();
    assert_eq!(okay.command, adbwire::OKAY);
    send(&mut c, adbwire::WRTE, 7, okay.arg0, b"x");
    let answer = adbwire::read_packet(&mut c).unwrap();
    assert_eq!(answer.command, adbwire::OKAY, "the stream was not there");
    let (mut service, _) = services.accept().unwrap();
    let mut b = [0u8; 1];
    std::io::Read::read_exact(&mut service, &mut b).unwrap();
    assert_eq!(&b, b"x");
}
