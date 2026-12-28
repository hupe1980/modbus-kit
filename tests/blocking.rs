//! The blocking clients against a loopback server and scripted peers.

mod support;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use modbus_kit::client::Discard;
use modbus_kit::pdu::ReadDeviceIdCode;
use modbus_kit::server::{Memory, Server};
use modbus_kit::{Error, Exception, Request, Response, RtuClient, TcpClient, TcpServer};
use support::{read_n, scripted, spawn_server};

type Mem = Memory<32, 32, 128, 32>;

#[test]
fn every_function_over_tcp() {
    let mut memory = Mem::new().with_device_identification("ACME", "PV-1", "1.0");
    memory.discrete_inputs_mut()[2] = true;
    memory.input_registers_mut()[..2].copy_from_slice(&[7, 8]);
    let (addr, _) = spawn_server(Server::tcp(), memory);
    let mut client = TcpClient::connect(addr, 1).unwrap();

    client.write_single_coil(1, true).unwrap();
    client.write_multiple_coils(4, &[true, true]).unwrap();
    assert_eq!(client.read_coils(0, 6).unwrap()[..], [false, true, false, false, true, true]);
    assert_eq!(client.read_discrete_inputs(0, 3).unwrap()[..], [false, false, true]);
    client.write_single_register(0, 0x12).unwrap();
    client.write_multiple_registers(1, &[2, 3]).unwrap();
    client.mask_write_register(0, 0x00F2, 0x0025).unwrap();
    assert_eq!(client.read_holding_registers(0, 3).unwrap()[..], [0x17, 2, 3]);
    assert_eq!(client.read_input_registers(0, 2).unwrap()[..], [7, 8]);
    assert_eq!(client.read_write_multiple_registers(10, 2, 10, &[5, 6]).unwrap()[..], [5, 6]);
    let info = client.read_device_identification(ReadDeviceIdCode::Basic).unwrap();
    assert_eq!(info.to_string(), "ACME PV-1 1.0");
    assert_eq!(info.conformity(), 0x81);
    assert_eq!(client.read_device_object(1).unwrap(), b"PV-1");
    let custom = client.call(&Request::custom(0x41, &[]).unwrap());
    assert_eq!(custom.unwrap_err().exception(), Some(Exception::IllegalFunction));
}

#[test]
fn an_exception_is_an_error_with_the_code() {
    let (addr, _) = spawn_server(Server::tcp(), Mem::new());
    let mut client = TcpClient::connect(addr, 1).unwrap();
    let err = client.read_holding_registers(127, 2).unwrap_err();
    assert_eq!(err.exception(), Some(Exception::IllegalDataAddress));
    assert!(!err.is_retryable());
    assert_eq!(err.to_string(), "device answered illegal data address (0x02)");
    assert_eq!(client.read_holding_registers(0, 1).unwrap()[..], [0], "the connection is still fine");
}

#[test]
fn a_silent_peer_times_out_on_time() {
    let addr = scripted(vec![Box::new(|mut s: TcpStream| {
        let _ = s.read(&mut [0; 64]);
        thread::sleep(Duration::from_secs(2));
    })]);
    let mut client = TcpClient::connect(addr, 1).unwrap().with_timeout(Duration::from_millis(200));
    let started = Instant::now();
    assert!(matches!(client.read_holding_registers(0, 1), Err(Error::Timeout { discarded: None })));
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(200) && took < Duration::from_millis(400), "{took:?}");
}

#[test]
fn a_trickling_peer_still_times_out() {
    let addr = scripted(vec![Box::new(|mut s: TcpStream| {
        let _ = s.read(&mut [0; 64]);
        for _ in 0..40 {
            if s.write_all(&[0]).is_err() {
                return;
            }
            thread::sleep(Duration::from_millis(30));
        }
    })]);
    let mut client = TcpClient::connect(addr, 1).unwrap().with_timeout(Duration::from_millis(200));
    let started = Instant::now();
    assert!(client.read_holding_registers(0, 1).is_err());
    assert!(started.elapsed() < Duration::from_millis(400));
}

#[test]
fn an_invalid_request_sends_nothing() {
    let (tx, rx) = std::sync::mpsc::channel();
    let addr = scripted(vec![Box::new(move |mut s: TcpStream| {
        s.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
        let n = s.read(&mut [0; 64]).unwrap_or(0);
        tx.send(n).unwrap();
    })]);
    let mut client = TcpClient::connect(addr, 1).unwrap();
    assert!(matches!(client.read_holding_registers(0, 126), Err(Error::Invalid(_))));
    assert_eq!(rx.recv().unwrap(), 0);
}

#[test]
fn each_call_names_its_unit() {
    let (addr, _) = spawn_server(Server::tcp().units([1, 2]), Mem::new());
    let mut client = TcpClient::connect(addr, 1).unwrap().with_timeout(Duration::from_millis(150));
    client.unit(2).write_single_register(0, 9).unwrap();
    assert_eq!(client.read_holding_registers(0, 1).unwrap()[..], [9], "one store behind both units");
    assert!(matches!(client.unit(3).read_holding_registers(0, 1), Err(Error::Timeout { .. })));
    assert_eq!(
        client.unit(2).read_holding_registers(0, 1).unwrap()[..],
        [9],
        "still in step after a timeout"
    );
}

#[test]
fn a_dropped_connection_is_reopened_for_the_next_request() {
    let (addr, _) = spawn_server(Server::tcp(), Mem::new());
    let proxy = scripted(vec![
        Box::new(|mut s: TcpStream| {
            let _ = read_n(&mut s, 12);
            // Hang up without answering.
        }),
        Box::new(move |mut s: TcpStream| {
            let mut upstream = TcpStream::connect(addr).unwrap();
            let request = read_n(&mut s, 12);
            upstream.write_all(&request).unwrap();
            let mut reply = [0; 11];
            upstream.read_exact(&mut reply).unwrap();
            s.write_all(&reply).unwrap();
        }),
    ]);
    let mut client = TcpClient::connect(proxy, 1).unwrap();
    assert!(matches!(client.read_holding_registers(0, 1), Err(Error::Io(_))));
    assert_eq!(client.read_holding_registers(0, 1).unwrap()[..], [0]);
}

#[test]
fn rtu_over_tcp_and_broadcast() {
    let (addr, memory) = spawn_server(Server::rtu_over_tcp(17).unwrap(), Mem::new());
    let mut bus = RtuClient::over_tcp(addr).unwrap().with_turnaround(Duration::from_millis(20));
    bus.unit(17).write_multiple_registers(0, &[1, 2, 3]).unwrap();
    assert_eq!(bus.unit(17).read_holding_registers(0, 3).unwrap()[..], [1, 2, 3]);
    bus.broadcast().write_single_register(5, 55).unwrap();
    assert_eq!(bus.unit(17).read_holding_registers(5, 1).unwrap()[..], [55]);
    assert_eq!(memory.lock().unwrap().holding_registers()[5], 55);
    for err in [
        bus.unit(0).read_holding_registers(0, 1).unwrap_err(),
        bus.unit(0).write_single_register(5, 66).unwrap_err(),
        bus.unit(0).read_write_multiple_registers(0, 1, 5, &[66]).unwrap_err(),
    ] {
        let Error::Invalid(e) = err else { panic!("{err:?}") };
        assert_eq!(e.problem, modbus_kit::pdu::Problem::BroadcastUnit, "unit(0) waits for an answer");
    }
    assert_eq!(memory.lock().unwrap().holding_registers()[5], 55, "nothing was sent");
    let response = bus.unit(17).call(&Request::read_input_registers(0, 1).unwrap()).unwrap();
    assert!(matches!(response, Response::ReadInputRegisters(_)));
}

#[test]
fn rtu_custom_function_completes_after_silence() {
    struct Echo;
    impl modbus_kit::server::Handler for Echo {
        fn custom(
            &mut self,
            _: modbus_kit::UnitId,
            _: u8,
            data: &[u8],
            out: &mut [u8],
        ) -> Result<usize, Exception> {
            out[..data.len()].copy_from_slice(data);
            Ok(data.len())
        }
    }
    let (addr, _) = spawn_server(Server::rtu_over_tcp(3).unwrap(), Echo);
    let mut bus = RtuClient::over_tcp(addr).unwrap();
    let response = bus.unit(3).call(&Request::custom(0x41, &[1, 2, 3]).unwrap()).unwrap();
    assert_eq!(response, Response::Custom { function: 0x41, data: &[1, 2, 3] });
}

#[test]
fn rtu_a_never_silent_port_returns_within_the_timeout() {
    /// A port that always has a byte of noise.
    struct Chatty;
    impl Read for Chatty {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            thread::sleep(Duration::from_micros(200));
            buf[0] = 0x55;
            Ok(1)
        }
    }
    impl Write for Chatty {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut bus = RtuClient::new(Chatty, 115_200).with_timeout(Duration::from_millis(100));
    let started = Instant::now();
    assert!(matches!(bus.unit(1).read_coils(0, 1), Err(Error::Timeout { .. })));
    assert!(started.elapsed() < Duration::from_millis(350), "{:?}", started.elapsed());
}

/// A serial port whose device answers the first request after the client gave up, and
/// the second one at once.
struct LateDevice {
    writes: usize,
    queue: std::collections::VecDeque<(Instant, Vec<u8>)>,
}

impl LateDevice {
    fn reply(value: u16) -> Vec<u8> {
        let [hi, lo] = value.to_be_bytes();
        let mut out = [0; modbus_kit::rtu::MAX_ADU];
        let n = modbus_kit::rtu::encode(17.into(), &[0x03, 0x02, hi, lo], &mut out).unwrap();
        out[..n].to_vec()
    }
}

impl Read for LateDevice {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some((at, bytes)) = self.queue.front() {
            if Instant::now() >= *at {
                let n = bytes.len().min(buf.len());
                buf[..n].copy_from_slice(&bytes[..n]);
                self.queue.pop_front();
                return Ok(n);
            }
        }
        thread::sleep(Duration::from_millis(5));
        Err(std::io::ErrorKind::TimedOut.into())
    }
}

impl Write for LateDevice {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.writes += 1;
        let (delay, value) = if self.writes == 1 { (150, 0xAAAA) } else { (10, 0xBBBB) };
        self.queue.push_back((Instant::now() + Duration::from_millis(delay), Self::reply(value)));
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn rtu_a_late_reply_is_drained_before_the_next_request() {
    let port = LateDevice { writes: 0, queue: std::collections::VecDeque::default() };
    let mut bus = RtuClient::new(port, 115_200).with_timeout(Duration::from_millis(100));
    assert!(matches!(bus.unit(17).read_holding_registers(0, 1), Err(Error::Timeout { .. })));
    thread::sleep(Duration::from_millis(80)); // the late reply is now on the line
    let regs = bus.unit(17).read_holding_registers(0, 1).unwrap();
    assert_eq!(regs[0], 0xBBBB, "its own reply, not the late 0xAAAA");
    assert!(bus.get_ref().unwrap().queue.is_empty());
}

/// A serial port whose device answers every request with a corrupted CRC: a wrong baud
/// rate or parity looks like this.
struct GarbledDevice(Vec<u8>);

impl Read for GarbledDevice {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.0.is_empty() {
            thread::sleep(Duration::from_millis(5));
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        let n = self.0.len().min(buf.len());
        buf[..n].copy_from_slice(&self.0[..n]);
        self.0.drain(..n);
        Ok(n)
    }
}

impl Write for GarbledDevice {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut reply = LateDevice::reply(0x1234);
        *reply.last_mut().unwrap() ^= 0xFF;
        self.0.extend(reply);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn rtu_a_timeout_names_what_was_discarded() {
    let mut bus = RtuClient::new(GarbledDevice(Vec::new()), 115_200).with_timeout(Duration::from_millis(60));
    let err = bus.unit(17).read_holding_registers(0, 1).unwrap_err();
    assert!(matches!(err, Error::Timeout { discarded: Some(Discard::Crc) }), "{err:?}");
    assert!(err.to_string().contains("CRC"), "{err}");
    assert!(err.is_retryable());
}

#[test]
fn device_text_is_escaped_on_display() {
    let memory = Mem::new().with_device_identification("ACME\x1b[2J\n", "PV-1", "1.0");
    let (addr, _) = spawn_server(Server::tcp(), memory);
    let mut client = TcpClient::connect(addr, 1).unwrap();
    let info = client.unit(1).read_device_identification(ReadDeviceIdCode::Basic).unwrap();
    assert_eq!(info.to_string(), r"ACME\x1b[2J\x0a PV-1 1.0");
    assert_eq!(info.vendor_name().unwrap().to_string(), r"ACME\x1b[2J\x0a");
    assert_eq!(info.get(0), Some(&b"ACME\x1b[2J\n"[..]), "raw bytes stay available");
}

#[test]
fn the_server_serves_32_connections_and_closes_the_33rd() {
    let (addr, _) = spawn_server(Server::tcp(), Mem::new());
    let open: Vec<TcpClient> = (0..32).map(|_| TcpClient::connect(addr, 1).unwrap()).collect();
    let mut extra = TcpStream::connect(addr).unwrap();
    extra.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    assert_eq!(extra.read(&mut [0; 8]).unwrap_or(0), 0, "closed at once");
    drop(open);
    thread::sleep(Duration::from_millis(200)); // the threads notice the closed peers
    let mut client = TcpClient::connect(addr, 1).unwrap();
    assert!(client.read_holding_registers(0, 1).is_ok(), "a slot is free again");
}

#[test]
fn a_panicking_handler_ends_only_its_connection() {
    struct Fragile;
    impl modbus_kit::server::Handler for Fragile {
        fn read_holding_registers(
            &mut self,
            _: modbus_kit::UnitId,
            span: modbus_kit::Span,
            out: &mut [u16],
        ) -> Result<(), Exception> {
            assert!(span.address() != 13, "a bug in the handler");
            out.fill(7);
            Ok(())
        }
    }
    let (addr, _) = spawn_server(Server::tcp(), Fragile);
    let mut first = TcpClient::connect(addr, 1).unwrap().with_timeout(Duration::from_millis(300));
    assert!(first.read_holding_registers(13, 1).is_err(), "that connection dies");
    let mut second = TcpClient::connect(addr, 1).unwrap();
    assert_eq!(&second.read_holding_registers(0, 2).unwrap()[..], [7, 7]);
}

#[test]
fn silent_connections_are_closed_so_they_cannot_hold_every_slot() {
    let listener = TcpServer::bind("127.0.0.1:0").unwrap().with_idle_timeout(Duration::from_millis(200));
    let addr = listener.local_addr().unwrap();
    let device = Arc::new(Mutex::new(Mem::new()));
    let shared = Arc::clone(&device);
    thread::spawn(move || listener.serve(&shared));
    let silent: Vec<TcpStream> = (0..32).map(|_| TcpStream::connect(addr).unwrap()).collect();
    thread::sleep(Duration::from_millis(500));
    let mut client = TcpClient::connect(addr, 1).unwrap();
    assert!(client.read_holding_registers(0, 1).is_ok(), "the silent peers were closed");
    drop(silent);
}

#[test]
fn a_reply_under_another_unit_is_reported_not_waited_out() {
    // The device answers transaction 0 under unit 255 although unit 1 was asked.
    let addr = scripted(vec![Box::new(|mut s: TcpStream| {
        let request = read_n(&mut s, 12);
        let reply = [request[0], request[1], 0, 0, 0, 5, 0xFF, 0x03, 0x02, 0x00, 0x2A];
        s.write_all(&reply).unwrap();
        thread::sleep(Duration::from_millis(300));
    })]);
    let mut client = TcpClient::connect(addr, 1).unwrap().with_timeout(Duration::from_secs(2));
    let started = Instant::now();
    let err = client.read_holding_registers(0, 1).unwrap_err();
    assert!(
        matches!(err, Error::Protocol(modbus_kit::pdu::ProtocolError::Unit { expected: 1, actual: 255 })),
        "{err:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(1), "no wait for the timeout");
}

#[test]
fn a_zero_timeout_is_refused_before_sending() {
    let (addr, memory) = spawn_server(Server::tcp(), Mem::new());
    let mut client = TcpClient::connect(addr, 1).unwrap().with_timeout(Duration::ZERO);
    let err = client.write_single_register(0, 5).unwrap_err();
    assert!(matches!(&err, Error::Io(e) if e.kind() == std::io::ErrorKind::InvalidInput), "{err:?}");
    thread::sleep(Duration::from_millis(50));
    assert_eq!(memory.lock().unwrap().holding_registers()[0], 0, "nothing was sent");
}

#[test]
fn rtu_over_tcp_reconnects_after_the_gateway_closes() {
    let addr = scripted(vec![
        Box::new(|mut s: TcpStream| {
            let _ = read_n(&mut s, 8); // the gateway drops the first connection
        }),
        Box::new(|mut s: TcpStream| {
            let _ = read_n(&mut s, 8);
            let mut reply = [0; 16];
            let n = modbus_kit::rtu::encode(modbus_kit::UnitId(17), &[0x03, 0x02, 0x00, 0x2A], &mut reply)
                .unwrap();
            s.write_all(&reply[..n]).unwrap();
            thread::sleep(Duration::from_millis(100));
        }),
    ]);
    let mut bus = RtuClient::over_tcp(addr).unwrap().with_timeout(Duration::from_millis(300));
    assert!(bus.unit(17).read_holding_registers(0, 1).is_err(), "the first request is lost, not repeated");
    assert_eq!(bus.unit(17).read_holding_registers(0, 1).unwrap()[..], [42]);
}

#[test]
fn a_trace_sees_every_frame_both_ways() {
    static SEEN: Mutex<Vec<(modbus_kit::blocking::Direction, Vec<u8>)>> = Mutex::new(Vec::new());
    let (addr, _) = spawn_server(Server::tcp(), Mem::new());
    let mut client = TcpClient::connect(addr, 1)
        .unwrap()
        .with_trace(|dir, bytes| SEEN.lock().unwrap().push((dir, bytes.to_vec())));
    client.read_holding_registers(0, 1).unwrap();
    let seen = SEEN.lock().unwrap();
    assert_eq!(seen[0], (modbus_kit::blocking::Direction::Sent, vec![0, 0, 0, 0, 0, 6, 1, 3, 0, 0, 0, 1]));
    let received: Vec<u8> = seen[1..].iter().flat_map(|(_, b)| b.clone()).collect();
    assert_eq!(received, [0, 0, 0, 0, 0, 5, 1, 3, 2, 0, 0]);
    assert_eq!(seen[0].0.to_string(), "tx");
}

#[test]
fn clients_and_server_move_between_threads() {
    fn send<T: Send>() {}
    send::<TcpClient>();
    send::<TcpClient<Wrapped>>();
    send::<RtuClient<std::fs::File>>();
    send::<TcpServer>();
    send::<Error>();
}

#[test]
fn rtu_over_tcp_a_reply_split_by_a_network_pause_is_still_one_reply() {
    let addr = scripted(vec![Box::new(|mut s: TcpStream| {
        let _ = read_n(&mut s, 8);
        let mut out = [0; modbus_kit::rtu::MAX_ADU];
        let n = modbus_kit::rtu::encode(1.into(), &[0x03, 0x02, 0x00, 0x2A], &mut out).unwrap();
        s.write_all(&out[..3]).unwrap();
        thread::sleep(Duration::from_millis(80));
        s.write_all(&out[3..n]).unwrap();
        thread::sleep(Duration::from_millis(200));
    })]);
    let mut bus = RtuClient::over_tcp(addr).unwrap().with_timeout(Duration::from_millis(500));
    assert_eq!(bus.unit(1).read_holding_registers(0, 1).unwrap()[0], 42);
}

#[test]
fn rtu_over_tcp_server_waits_for_a_request_split_by_a_network_pause() {
    let mut memory = Mem::new();
    memory.holding_registers_mut()[0] = 42;
    let device = Arc::new(Mutex::new(memory));
    let server = TcpServer::bind("127.0.0.1:0").unwrap().with_server(Server::rtu_over_tcp(1).unwrap());
    let addr = server.local_addr().unwrap();
    let serving = Arc::clone(&device);
    thread::spawn(move || server.serve(&serving));

    let mut request = [0; modbus_kit::rtu::MAX_ADU];
    let n = modbus_kit::rtu::encode(1.into(), &[0x03, 0, 0, 0, 1], &mut request).unwrap();
    let mut s = TcpStream::connect(addr).unwrap();
    s.write_all(&request[..4]).unwrap();
    thread::sleep(Duration::from_millis(80));
    s.write_all(&request[4..n]).unwrap();
    assert_eq!(read_n(&mut s, 7)[3..5], [0, 42]);
}

#[test]
fn a_connection_that_only_broadcasts_is_not_idle() {
    let device = Arc::new(Mutex::new(Mem::new()));
    let server = TcpServer::bind("127.0.0.1:0")
        .unwrap()
        .with_server(Server::rtu_over_tcp(1).unwrap())
        .with_idle_timeout(Duration::from_millis(200));
    let addr = server.local_addr().unwrap();
    let serving = Arc::clone(&device);
    thread::spawn(move || server.serve(&serving));

    let mut bus = RtuClient::over_tcp(addr).unwrap().with_turnaround(Duration::from_millis(50));
    for value in 1..=8 {
        bus.broadcast().write_single_register(0, value).unwrap();
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(bus.unit(1).read_holding_registers(0, 1).unwrap()[0], 8, "every broadcast applied");
}

#[test]
fn a_peer_trickling_bytes_that_never_form_a_request_loses_its_slot() {
    let server = TcpServer::bind("127.0.0.1:0").unwrap().with_idle_timeout(Duration::from_millis(200));
    let addr = server.local_addr().unwrap();
    let device = Arc::new(Mutex::new(Mem::new()));
    thread::spawn(move || server.serve(&device));

    let mut s = TcpStream::connect(addr).unwrap();
    s.write_all(&[0, 1, 0, 0, 0, 254, 1]).unwrap(); // a header announcing 253 bytes of PDU
    let started = Instant::now();
    let closed = loop {
        if s.write_all(&[3]).is_err() || started.elapsed() > Duration::from_secs(2) {
            break started.elapsed();
        }
        thread::sleep(Duration::from_millis(10));
    };
    assert!(closed < Duration::from_millis(800), "held for {closed:?}");
}

#[test]
fn a_tcp_timeout_after_a_stale_reply_says_so() {
    let addr = scripted(vec![Box::new(|mut s: TcpStream| {
        let _ = read_n(&mut s, 12); // request 0: never answered in time
        let _ = read_n(&mut s, 12); // request 1: only request 0's late answer comes
        s.write_all(&[0, 0, 0, 0, 0, 5, 1, 3, 2, 0, 7]).unwrap();
        thread::sleep(Duration::from_millis(300));
    })]);
    let mut client = TcpClient::connect(addr, 1).unwrap().with_timeout(Duration::from_millis(100));
    assert!(matches!(client.read_holding_registers(0, 1), Err(Error::Timeout { discarded: None })));
    let err = client.read_holding_registers(0, 1).unwrap_err();
    assert!(matches!(err, Error::Timeout { discarded: Some(Discard::Stale { transaction: 0 }) }), "{err:?}");
}

/// A stream that is not a plain `TcpStream` (as a TLS stream is not): the client must
/// rely on the socket's read timeout and keep its own deadline.
struct Wrapped(TcpStream);

impl Read for Wrapped {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for Wrapped {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

/// Read one MBAP read-holding request and answer it with `value`.
fn answer_one_read(s: &mut TcpStream, value: u16) {
    let req = read_n(s, 12);
    let [hi, lo] = value.to_be_bytes();
    s.write_all(&[req[0], req[1], 0, 0, 0, 5, req[6], 3, 2, hi, lo]).unwrap();
}

#[test]
fn a_plain_stream_handed_over_keeps_the_exact_deadline() {
    let addr = scripted(vec![Box::new(|mut s: TcpStream| {
        let _ = s.read(&mut [0; 64]);
        thread::sleep(Duration::from_secs(2));
    })]);
    // No read timeout on the socket: the client sets the time left before each read.
    let stream = TcpStream::connect(addr).unwrap();
    let mut client = TcpClient::from_stream(stream, 1).unwrap().with_timeout(Duration::from_millis(300));
    let started = Instant::now();
    assert!(matches!(client.read_holding_registers(0, 1), Err(Error::Timeout { discarded: None })));
    assert!(started.elapsed() < Duration::from_millis(450), "{:?}", started.elapsed());
}

#[test]
fn a_stream_that_times_out_its_reads_carries_every_request_and_times_out() {
    let (addr, _) = spawn_server(Server::tcp(), Mem::new());
    let open = move || {
        let tcp = TcpStream::connect(addr)?;
        tcp.set_read_timeout(Some(Duration::from_millis(50)))?;
        Ok(Wrapped(tcp))
    };
    let mut client = TcpClient::connect_with(open, 1).unwrap();
    client.write_multiple_registers(0, &[1, 2, 3]).unwrap();
    assert_eq!(client.read_holding_registers(0, 3).unwrap()[..], [1, 2, 3]);
    assert_eq!(client.unit(9).read_holding_registers(0, 1).unwrap()[..], [1]);

    let silent = scripted(vec![Box::new(|mut s: TcpStream| {
        let _ = s.read(&mut [0; 64]);
        thread::sleep(Duration::from_secs(2));
    })]);
    let tcp = TcpStream::connect(silent).unwrap();
    tcp.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
    let mut client =
        TcpClient::from_stream(Wrapped(tcp), 1).unwrap().with_timeout(Duration::from_millis(300));
    let started = Instant::now();
    assert!(matches!(client.read_holding_registers(0, 1), Err(Error::Timeout { discarded: None })));
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(300) && took < Duration::from_millis(450), "{took:?}");
}

#[test]
fn an_opener_reopens_before_the_next_request_and_nothing_is_sent_twice() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SECOND: AtomicUsize = AtomicUsize::new(0);
    let addr = scripted(vec![
        Box::new(|mut s: TcpStream| answer_one_read(&mut s, 7)), // then closes
        Box::new(|mut s: TcpStream| {
            answer_one_read(&mut s, 8);
            SECOND.fetch_add(1, Ordering::SeqCst);
            s.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
            if let Ok(n) = s.read(&mut [0; 64]) {
                SECOND.fetch_add(n, Ordering::SeqCst); // a resent request would land here
            }
        }),
    ]);
    let opened = Arc::new(Mutex::new(0));
    let count = Arc::clone(&opened);
    let mut client = TcpClient::connect_with(
        move || {
            *count.lock().unwrap() += 1;
            Wrapped::open(addr)
        },
        1,
    )
    .unwrap();
    assert_eq!(client.read_holding_registers(0, 1).unwrap()[..], [7]);
    thread::sleep(Duration::from_millis(50));
    assert!(matches!(client.read_holding_registers(0, 1), Err(Error::Io(_))), "the lost request fails");
    assert_eq!(*opened.lock().unwrap(), 1, "no reconnection inside a request");
    assert_eq!(client.read_holding_registers(0, 1).unwrap()[..], [8]);
    assert_eq!(*opened.lock().unwrap(), 2);
    thread::sleep(Duration::from_millis(400));
    assert_eq!(SECOND.load(Ordering::SeqCst), 1, "the second connection saw one request only");
}

impl Wrapped {
    fn open(addr: std::net::SocketAddr) -> std::io::Result<Self> {
        let tcp = TcpStream::connect(addr)?;
        tcp.set_read_timeout(Some(Duration::from_millis(50)))?;
        Ok(Self(tcp))
    }
}

#[test]
fn a_client_made_from_a_stream_says_it_cannot_reconnect() {
    let addr = scripted(vec![Box::new(|mut s: TcpStream| {
        let _ = s.read(&mut [0; 64]); // and close
    })]);
    let mut client = TcpClient::from_stream(Wrapped::open(addr).unwrap(), 1).unwrap();
    assert!(matches!(client.read_holding_registers(0, 1), Err(Error::Io(_))));
    let Err(Error::Io(e)) = client.read_holding_registers(0, 1) else { panic!("expected an I/O error") };
    assert_eq!(e.kind(), std::io::ErrorKind::NotConnected);
    assert_eq!(client.reconnect().unwrap_err().kind(), std::io::ErrorKind::NotConnected);
}

#[test]
fn serve_with_a_refusing_wrap_frees_every_slot_and_serves_wrapped_streams() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let server = TcpServer::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let device = Arc::new(Mutex::new(Mem::new()));
    device.lock().unwrap().holding_registers_mut()[0] = 230;
    let shared = Arc::clone(&device);
    let seen = AtomicUsize::new(0);
    thread::spawn(move || {
        let wrap = move |tcp| {
            if seen.fetch_add(1, Ordering::SeqCst) < 40 {
                return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "no certificate"));
            }
            Ok(Wrapped(tcp))
        };
        server.serve_with(&shared, wrap, |_, _, _| true)
    });
    for _ in 0..40 {
        let mut peer = TcpStream::connect(addr).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert_eq!(peer.read(&mut [0; 8]).unwrap_or(0), 0, "a refused peer is closed");
    }
    let mut client = TcpClient::connect(addr, 1).unwrap();
    assert_eq!(client.read_holding_registers(0, 1).unwrap()[..], [230]);
}

#[test]
fn one_impl_serves_the_scopes_of_every_client() {
    use modbus_kit::blocking::{Link, UnitScope};
    trait Holding {
        fn first(&mut self) -> Result<u16, Error>;
    }
    impl<L: Link> Holding for UnitScope<'_, L> {
        fn first(&mut self) -> Result<u16, Error> {
            Ok(self.read_holding_registers(0, 1)?[0])
        }
    }
    let mut memory = Mem::new();
    memory.holding_registers_mut()[0] = 42;
    let (tcp, _) = spawn_server(Server::tcp(), memory.clone());
    let (rtu, _) = spawn_server(Server::rtu_over_tcp(17).unwrap(), memory);
    assert_eq!(TcpClient::connect(tcp, 1).unwrap().unit(1).first().unwrap(), 42);
    assert_eq!(RtuClient::over_tcp(rtu).unwrap().unit(17).first().unwrap(), 42);
}
