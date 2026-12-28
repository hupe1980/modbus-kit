//! Authorization: a refused request answers 01 and never runs.

mod support;

use std::cell::Cell;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::thread;

use modbus_kit::pdu::{Bits, BitsMut, Words};
use modbus_kit::server::{Handler, Memory, NoReply, Served, Server};
use modbus_kit::{Error, Exception, Request, Span, TcpClient, TcpServer, UnitId, rtu, tcp};
use support::{request_pdu, seeds};

/// Admits only what `admit` does and counts everything that runs, whatever the function.
struct Guarded {
    admit: fn(UnitId, &Request<'_>) -> bool,
    ran: Cell<usize>,
}

impl Guarded {
    fn new(admit: fn(UnitId, &Request<'_>) -> bool) -> Self {
        Self { admit, ran: Cell::new(0) }
    }
    /// Counts the call and returns what it answers.
    fn run<T>(&self, answer: T) -> T {
        self.ran.set(self.ran.get() + 1);
        answer
    }
}

impl Handler for Guarded {
    fn authorize(&mut self, unit: UnitId, request: &Request<'_>) -> Result<(), Exception> {
        if (self.admit)(unit, request) { Ok(()) } else { Err(Exception::IllegalFunction) }
    }
    fn read_coils(&mut self, _: UnitId, _: Span, _: &mut BitsMut<'_>) -> Result<(), Exception> {
        self.run(Ok(()))
    }
    fn read_discrete_inputs(&mut self, _: UnitId, _: Span, _: &mut BitsMut<'_>) -> Result<(), Exception> {
        self.run(Ok(()))
    }
    fn read_holding_registers(&mut self, _: UnitId, _: Span, _: &mut [u16]) -> Result<(), Exception> {
        self.run(Ok(()))
    }
    fn read_input_registers(&mut self, _: UnitId, _: Span, _: &mut [u16]) -> Result<(), Exception> {
        self.run(Ok(()))
    }
    fn write_coils(&mut self, _: UnitId, _: u16, _: Bits<'_>) -> Result<(), Exception> {
        self.run(Ok(()))
    }
    fn write_registers(&mut self, _: UnitId, _: u16, _: Words<'_>) -> Result<(), Exception> {
        self.run(Ok(()))
    }
    fn device_object(&self, _: UnitId, _: u8) -> Option<&[u8]> {
        self.run(Some(b"x"))
    }
    fn custom(&mut self, _: UnitId, _: u8, _: &[u8], _: &mut [u8]) -> Result<usize, Exception> {
        self.run(Ok(0))
    }
}

fn ask(handler: &mut impl Handler, pdu: &[u8]) -> Vec<u8> {
    let (mut frame, mut out) = ([0; 260], [0; 260]);
    let n = tcp::encode(7, 1.into(), pdu, &mut frame).unwrap();
    match Server::tcp().receive(&frame[..n], handler, &mut out) {
        Served::Reply { len, .. } => out[7..len].to_vec(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn whatever_is_refused_never_runs() {
    let (mut refusing, mut admitting) = (Guarded::new(|_, _| false), Guarded::new(|_, _| true));
    for seed in seeds(500) {
        let pdu = request_pdu(&mut support::Rng::new(seed));
        assert_eq!(ask(&mut refusing, &pdu), [pdu[0] | 0x80, 1], "{pdu:02x?}");
        assert_eq!(refusing.ran.get(), 0, "{pdu:02x?}");
        // The same request runs when it is admitted, so the count above means something.
        ask(&mut admitting, &pdu);
        assert_ne!(admitting.ran.replace(0), 0, "{pdu:02x?}");
    }
}

#[test]
fn a_malformed_request_is_answered_as_such_before_the_rule_sees_it() {
    let mut handler = Guarded::new(|_, _| panic!("not a request"));
    assert_eq!(ask(&mut handler, &[3, 0, 0, 0, 126]), [0x83, 3], "126 registers");
}

#[test]
fn function_23_is_one_decision_and_a_refused_broadcast_is_silent() {
    let mut handler = Guarded::new(|_, r| r.is_read_only());
    assert_eq!(ask(&mut handler, &[0x17, 0, 0, 0, 1, 0, 0, 0, 1, 2, 0, 9]), [0x97, 1]);
    assert_eq!(handler.ran.get(), 0, "neither the write nor the read of 23 ran");

    let (mut frame, mut out) = ([0; 256], [0; 260]);
    let n = rtu::encode(0.into(), &[6, 0, 0, 0, 9], &mut frame).unwrap();
    let served = Server::rtu(17).unwrap().receive(&frame[..n], &mut handler, &mut out);
    assert!(matches!(served, Served::NoReply { why: NoReply::Broadcast, .. }), "{served:?}");
    assert_eq!(handler.ran.get(), 0);
}

/// Stands for a TLS session whose peer has a role.
struct Session {
    tcp: TcpStream,
    role: Option<&'static str>,
}

impl Read for Session {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.tcp.read(buf)
    }
}

impl Write for Session {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.tcp.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.tcp.flush()
    }
}

#[test]
fn a_rule_decides_by_the_connection_the_request_came_on() {
    let server = TcpServer::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let device = Arc::new(Mutex::new(Memory::<0, 0, 8, 0>::new()));
    let shared = Arc::clone(&device);
    let roles = Mutex::new(vec![None, Some("Viewer"), Some("Operator")]);
    thread::spawn(move || {
        let wrap = move |tcp| Ok(Session { tcp, role: roles.lock().unwrap().pop().flatten() });
        server.serve_with(&shared, wrap, |session, unit, request| match session.role {
            Some("Operator") => unit == 1.into(),
            Some("Viewer") => request.is_read_only(),
            _ => false,
        })
    });
    let refused = |r: Result<(), Error>| matches!(r, Err(Error::Exception(Exception::IllegalFunction)));
    let mut operator = TcpClient::connect(addr, 1).unwrap();
    operator.write_single_register(0, 7).unwrap();
    assert!(refused(operator.unit(2).write_single_register(0, 8)), "another unit");
    let mut viewer = TcpClient::connect(addr, 1).unwrap();
    assert_eq!(viewer.read_holding_registers(0, 1).unwrap()[..], [7]);
    assert!(refused(viewer.write_single_register(0, 9)));
    let mut nobody = TcpClient::connect(addr, 1).unwrap();
    assert!(refused(nobody.read_holding_registers(0, 1).map(|_| ())));
    assert_eq!(device.lock().unwrap().holding_registers()[0], 7);
}
