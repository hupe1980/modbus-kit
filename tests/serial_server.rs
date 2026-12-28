//! `RtuServer` and `RtuClient` on the two ends of one line, with and without an echo.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use modbus_kit::blocking::{RtuServer, StopHandle};
use modbus_kit::client::Discard;
use modbus_kit::server::{Handler, Memory, Server};
use modbus_kit::{Error, Response, RtuClient, UnitId};

type Mem = Memory<16, 16, 32, 16>;
type Queue = Arc<(Mutex<VecDeque<u8>>, Condvar)>;

/// One end of a line: reads time out after 10 ms; `echo` hears its own transmission.
struct End {
    rx: Queue,
    tx: Queue,
    echo: bool,
    /// When each write began, to check the silence kept before it.
    writes: Arc<Mutex<Vec<Instant>>>,
}

fn push(queue: &Queue, bytes: &[u8]) {
    queue.0.lock().unwrap().extend(bytes);
    queue.1.notify_all();
}

impl Read for End {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let guard = self.rx.0.lock().unwrap();
        let wait = Duration::from_millis(10);
        let (mut queue, _) = self.rx.1.wait_timeout_while(guard, wait, |q| q.is_empty()).unwrap();
        if queue.is_empty() {
            return Err(ErrorKind::TimedOut.into());
        }
        let n = buf.len().min(queue.len()).min(5); // in pieces, as a serial driver delivers
        for (slot, byte) in buf.iter_mut().zip(queue.drain(..n)) {
            *slot = byte;
        }
        Ok(n)
    }
}

impl Write for End {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.writes.lock().unwrap().push(Instant::now());
        if self.echo {
            push(&self.rx, buf);
        }
        push(&self.tx, buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A client's end of a line on which a device at `address` serves `handler`.
fn line<H: Handler + Send + 'static>(
    address: u8,
    handler: H,
    echo: bool,
) -> (End, StopHandle, Arc<Mutex<H>>) {
    let (a, b) = (Queue::default(), Queue::default());
    let client = End { rx: Arc::clone(&a), tx: Arc::clone(&b), echo, writes: Arc::default() };
    let device = End { rx: b, tx: a, echo: false, writes: Arc::default() };
    let server = RtuServer::new(device, 115_200, Server::rtu(address).unwrap());
    let stop = server.stop_handle();
    let handler = Arc::new(Mutex::new(handler));
    let shared = Arc::clone(&handler);
    thread::spawn(move || server.serve(&shared).unwrap());
    (client, stop, handler)
}

#[test]
fn a_device_on_a_line_answers_its_address_only() {
    let (port, stop, device) = line(17, Mem::new(), false);
    let mut bus = RtuClient::new(port, 115_200).with_timeout(Duration::from_millis(300));
    bus.unit(17).write_multiple_registers(0, &[1, 2, 3]).unwrap();
    assert_eq!(bus.unit(17).read_holding_registers(0, 3).unwrap()[..], [1, 2, 3]);
    bus.unit(17).write_multiple_coils(0, &[true, false, true]).unwrap();
    assert_eq!(bus.unit(17).read_coils(0, 3).unwrap()[..], [true, false, true]);
    assert!(matches!(bus.unit(18).read_coils(0, 1), Err(Error::Timeout { discarded: None })));
    bus.broadcast().write_single_register(5, 55).unwrap();
    assert_eq!(bus.unit(17).read_holding_registers(5, 1).unwrap()[..], [55]);
    assert_eq!(device.lock().unwrap().holding_registers()[5], 55);
    stop.stop();
    thread::sleep(Duration::from_millis(60));
    assert!(matches!(bus.unit(17).read_coils(0, 1), Err(Error::Timeout { .. })), "stopped");
}

#[test]
fn the_reply_waits_for_a_silent_line() {
    let (a, b) = (Queue::default(), Queue::default());
    let writes = Arc::new(Mutex::new(Vec::new()));
    let device = End { rx: Arc::clone(&b), tx: Arc::clone(&a), echo: false, writes: Arc::clone(&writes) };
    // 3.5 characters at 1200 baud are 32 ms.
    let server = RtuServer::new(device, 1200, Server::rtu(1).unwrap());
    thread::spawn(move || server.serve(&Mutex::new(Mem::new())));
    let mut frame = [0; 256];
    let n = modbus_kit::rtu::encode(1.into(), &[3, 0, 0, 0, 1], &mut frame).unwrap();
    let sent = Instant::now();
    push(&b, &frame[..n]);
    thread::sleep(Duration::from_millis(200));
    let reply = writes.lock().unwrap()[0];
    assert!(reply - sent >= Duration::from_millis(32), "{:?}", reply - sent);
}

/// Hears `7` on a custom function.
struct Custom;

impl Handler for Custom {
    fn custom(
        &mut self,
        _: UnitId,
        _: u8,
        data: &[u8],
        out: &mut [u8],
    ) -> Result<usize, modbus_kit::Exception> {
        out[..data.len()].copy_from_slice(data);
        Ok(data.len())
    }
}

#[test]
fn a_custom_function_ends_with_the_silence_on_both_sides() {
    let (port, _stop, _) = line(1, Custom, false);
    let mut bus = RtuClient::new(port, 115_200).with_timeout(Duration::from_millis(500));
    let request = modbus_kit::Request::custom(0x41, &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
    let Response::Custom { data, .. } = bus.unit(1).call(&request).unwrap() else { panic!() };
    assert_eq!(data, [1, 2, 3, 4, 5, 6, 7, 8]);
}

#[test]
fn an_adapter_that_echoes_works_when_told_and_is_named_when_not() {
    let (port, _stop, device) = line(17, Mem::new(), true);
    let mut bus = RtuClient::new(port, 115_200).with_timeout(Duration::from_millis(200)).with_local_echo();
    bus.unit(17).write_single_register(0, 9).unwrap();
    assert_eq!(device.lock().unwrap().holding_registers()[0], 9);
    assert_eq!(bus.unit(17).read_holding_registers(0, 1).unwrap()[..], [9]);
    // The echo of a write to an absent device is not its reply.
    assert!(matches!(bus.unit(18).write_single_register(0, 1), Err(Error::Timeout { .. })));
    // The echo of a broadcast is off the line before the next request.
    bus.broadcast().write_single_register(1, 5).unwrap();
    assert_eq!(bus.unit(17).read_holding_registers(1, 1).unwrap()[..], [5]);

    let (port, _stop, _) = line(17, Mem::new(), true);
    let mut untold = RtuClient::new(port, 115_200).with_timeout(Duration::from_millis(200));
    let read = untold.unit(18).read_holding_registers(0, 1);
    assert!(matches!(read, Err(Error::Timeout { discarded: Some(Discard::Echo) })), "{read:?}");
}
