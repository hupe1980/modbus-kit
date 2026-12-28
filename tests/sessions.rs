//! Long-lived sessions: what happens to connections and slots between requests.

mod support;

use std::io::Write;
use std::net::TcpStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use modbus_kit::server::{Handler, Memory, Server};
use modbus_kit::{Error, Exception, Request, Response, RtuClient, Span, TcpClient, TcpServer, UnitId};
use support::{read_n, scripted, spawn_server};

type Mem = Memory<32, 32, 128, 32>;

#[test]
fn a_connection_the_server_closed_while_idle_costs_no_request() {
    let server = TcpServer::bind("127.0.0.1:0").unwrap().with_idle_timeout(Duration::from_millis(100));
    let addr = server.local_addr().unwrap();
    let device = Arc::new(Mutex::new(Mem::new()));
    thread::spawn(move || server.serve(&device));
    let mut client = TcpClient::connect(addr, 1).unwrap();
    for value in 1..=10 {
        client.write_single_register(0, value).unwrap();
        thread::sleep(Duration::from_millis(150));
    }
}

#[test]
fn a_panicking_handler_gives_its_slot_back() {
    struct Fragile;
    impl Handler for Fragile {
        fn read_holding_registers(&mut self, _: UnitId, s: Span, _: &mut [u16]) -> Result<(), Exception> {
            assert!(s.address() != 13, "a bug in the handler");
            Ok(())
        }
    }
    let (addr, _) = spawn_server(Server::tcp(), Fragile);
    for _ in 0..100 {
        let mut client = TcpClient::connect(addr, 1).unwrap().with_timeout(Duration::from_millis(500));
        let _ = client.read_holding_registers(13, 1);
    }
    // All 32 slots serve at once. The last one is free once its thread has unwound.
    thread::sleep(Duration::from_millis(100));
    let mut clients: Vec<_> = (0..32).map(|_| TcpClient::connect(addr, 1).unwrap()).collect();
    assert!(clients.iter_mut().all(|c| c.read_holding_registers(0, 1).is_ok()));
}

#[test]
fn rtu_over_tcp_a_custom_reply_split_by_a_network_pause_is_still_one_reply() {
    let addr = scripted(vec![Box::new(|mut s: TcpStream| {
        let _ = read_n(&mut s, 5);
        let mut out = [0; modbus_kit::rtu::MAX_ADU];
        let n = modbus_kit::rtu::encode(1.into(), &[0x41, 1, 2, 3], &mut out).unwrap();
        s.write_all(&out[..3]).unwrap();
        thread::sleep(Duration::from_millis(80));
        s.write_all(&out[3..n]).unwrap();
        thread::sleep(Duration::from_millis(300));
    })]);
    let mut bus = RtuClient::over_tcp(addr).unwrap().with_timeout(Duration::from_millis(500));
    let request = Request::custom(0x41, &[1]).unwrap();
    assert_eq!(bus.unit(1).call(&request).unwrap(), Response::Custom { function: 0x41, data: &[1, 2, 3] });
}

#[test]
fn a_client_that_cannot_reopen_its_connection_says_so() {
    let (addr, _) = spawn_server(Server::rtu_over_tcp(1).unwrap(), Mem::new());
    let mut bus = RtuClient::new(TcpStream::connect(addr).unwrap(), 9600);
    assert!(bus.reconnect().is_err(), "nothing was reconnected");
}

#[test]
fn a_dead_path_is_reopened_after_three_silent_timeouts() {
    // The first connection swallows everything (a NAT entry expired); a new one works.
    let addr = scripted(vec![
        Box::new(|s: TcpStream| {
            thread::sleep(Duration::from_secs(3));
            drop(s);
        }),
        Box::new(|mut s: TcpStream| {
            let r = read_n(&mut s, 12);
            s.write_all(&[r[0], r[1], 0, 0, 0, 5, 1, 3, 2, 0, 7]).unwrap();
            thread::sleep(Duration::from_millis(300));
        }),
    ]);
    let mut client = TcpClient::connect(addr, 1).unwrap().with_timeout(Duration::from_millis(100));
    for _ in 0..3 {
        assert!(matches!(client.read_holding_registers(0, 1), Err(Error::Timeout { discarded: None })));
    }
    assert_eq!(client.read_holding_registers(0, 1).unwrap()[..], [7]);
}

#[test]
fn a_silent_unit_does_not_cost_the_connection_while_another_answers() {
    // One connection only: a gateway with a device at 1 and nothing at 2.
    let addr = scripted(vec![Box::new(|mut s: TcpStream| {
        for _ in 0..10 {
            let r = read_n(&mut s, 12);
            if r[6] == 1 {
                s.write_all(&[r[0], r[1], 0, 0, 0, 5, 1, 3, 2, 0, 7]).unwrap();
            }
        }
        thread::sleep(Duration::from_millis(300));
    })]);
    let mut client = TcpClient::connect(addr, 1).unwrap().with_timeout(Duration::from_millis(50));
    let port = |c: &TcpClient| c.get_ref().unwrap().local_addr().unwrap();
    let first = port(&client);
    for _ in 0..5 {
        assert!(matches!(client.unit(2).read_holding_registers(0, 1), Err(Error::Timeout { .. })));
        assert_eq!(client.read_holding_registers(0, 1).unwrap()[..], [7]);
    }
    assert_eq!(port(&client), first, "the same connection throughout");
}

#[test]
fn the_old_connection_is_closed_before_the_next_is_opened() {
    // Many devices accept a single client: the second connection would be refused.
    let server = TcpServer::bind("127.0.0.1:0").unwrap().with_max_connections(1);
    let addr = server.local_addr().unwrap();
    let device = Arc::new(Mutex::new(Mem::new()));
    thread::spawn(move || server.serve(&device));
    let mut client = TcpClient::connect(addr, 1).unwrap();
    client.write_single_register(0, 1).unwrap();
    for value in 2..=4 {
        // The server frees its slot once it has seen the close; until then it refuses.
        let deadline = Instant::now() + Duration::from_secs(2);
        client.reconnect().unwrap();
        while client.write_single_register(0, value).is_err() {
            assert!(Instant::now() < deadline, "the old connection still holds the only slot");
        }
    }
}

#[test]
fn a_reply_that_comes_after_its_timeout_does_not_disturb_the_next_request() {
    let addr = scripted(vec![Box::new(|mut s: TcpStream| {
        let first = read_n(&mut s, 12);
        thread::sleep(Duration::from_millis(150));
        s.write_all(&[first[0], first[1], 0, 0, 0, 5, 1, 3, 2, 0xAA, 0xAA]).unwrap();
        let second = read_n(&mut s, 12);
        s.write_all(&[second[0], second[1], 0, 0, 0, 5, 1, 3, 2, 0xBB, 0xBB]).unwrap();
        thread::sleep(Duration::from_millis(300));
    })]);
    let mut client = TcpClient::connect(addr, 1).unwrap().with_timeout(Duration::from_millis(50));
    assert!(client.read_holding_registers(0, 1).is_err());
    thread::sleep(Duration::from_millis(200));
    assert_eq!(client.read_holding_registers(0, 1).unwrap()[..], [0xBBBB]);
}

#[test]
fn a_stopped_server_returns_and_closes_its_connections() {
    let server = TcpServer::bind("127.0.0.1:0").unwrap();
    let (addr, stop) = (server.local_addr().unwrap(), server.stop_handle());
    let device = Arc::new(Mutex::new(Mem::new()));
    let serving = thread::spawn(move || server.serve(&device));
    let mut client = TcpClient::connect(addr, 1).unwrap().with_timeout(Duration::from_millis(500));
    client.write_single_register(0, 1).unwrap();
    stop.stop();
    serving.join().unwrap().unwrap();
    thread::sleep(Duration::from_millis(100));
    assert!(matches!(client.write_single_register(0, 2), Err(Error::Io(_))), "nobody listens any more");
    TcpServer::bind(addr).expect("the port is free again");
}

#[test]
fn a_serial_port_with_an_opener_is_opened_again_after_it_fails() {
    /// Fails its first write, as an unplugged adapter does.
    struct Unplugged(Arc<AtomicUsize>);
    impl std::io::Read for Unplugged {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            thread::sleep(Duration::from_millis(5));
            Ok(0)
        }
    }
    impl Write for Unplugged {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl Drop for Unplugged {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    let (held, opened) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (h, o) = (Arc::clone(&held), Arc::clone(&opened));
    let open = move || {
        assert_eq!(h.fetch_add(1, Ordering::SeqCst), 0, "the port is exclusive: close it first");
        o.fetch_add(1, Ordering::SeqCst);
        Ok(Unplugged(Arc::clone(&h)))
    };
    let mut bus = RtuClient::open_with(open, 115_200).unwrap().with_timeout(Duration::from_millis(50));
    for _ in 0..3 {
        assert!(matches!(bus.unit(1).read_coils(0, 1), Err(Error::Io(_))));
        assert!(bus.get_ref().is_none());
    }
    assert_eq!(opened.load(Ordering::SeqCst), 3);
}

#[test]
fn silence_on_a_serial_line_never_reopens_the_port() {
    struct Silent;
    impl std::io::Read for Silent {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            thread::sleep(Duration::from_millis(5));
            Ok(0)
        }
    }
    impl Write for Silent {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let opened = Arc::new(AtomicUsize::new(0));
    let o = Arc::clone(&opened);
    let open = move || {
        o.fetch_add(1, Ordering::SeqCst);
        Ok(Silent)
    };
    let mut bus = RtuClient::open_with(open, 115_200).unwrap().with_timeout(Duration::from_millis(20));
    for _ in 0..5 {
        assert!(matches!(bus.unit(1).read_coils(0, 1), Err(Error::Timeout { discarded: None })));
    }
    assert_eq!(opened.load(Ordering::SeqCst), 1, "an absent device is not a broken port");
}
