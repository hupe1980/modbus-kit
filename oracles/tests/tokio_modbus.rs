//! Interoperability with tokio-modbus (slowtec, MIT/Apache-2.0): its client against our
//! server, byte for byte; our blocking clients against its servers.
#![forbid(unsafe_code)]

#[path = "../../tests/support/mod.rs"]
mod support;

use std::future::{Ready, ready};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::thread;

use modbus_kit::client::Client;
use modbus_kit::server::{Memory, Served, Server};
use modbus_kit::{MAX_ADU, Request, RtuClient, TcpClient, TcpServer, tcp};
use tokio_modbus::client::{Reader, Writer};
use tokio_modbus::{ExceptionCode, Slave};

type Mem = Memory<64, 64, 64, 64>;

/// Our server, recording every request frame it receives.
fn recording_server(memory: Mem) -> (SocketAddr, Arc<Mutex<Vec<Vec<u8>>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let frames = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&frames);
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (mut server, mut memory) = (Server::tcp(), memory);
        let (mut buf, mut have, mut out) = ([0u8; 2048], 0, [0u8; MAX_ADU]);
        loop {
            match server.receive(&buf[..have], &mut memory, &mut out) {
                Served::NeedMore => match stream.read(&mut buf[have..]) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => have += n,
                },
                Served::Reply { consumed, len } => {
                    seen.lock().unwrap().push(buf[..consumed].to_vec());
                    stream.write_all(&out[..len]).unwrap();
                    buf.copy_within(consumed..have, 0);
                    have -= consumed;
                }
                Served::NoReply { consumed, .. } => {
                    buf.copy_within(consumed..have, 0);
                    have -= consumed;
                }
                Served::Broken { .. } => return,
            }
        }
    });
    (addr, frames)
}

#[tokio::test]
async fn their_client_against_our_server() {
    let mut memory = Mem::new();
    memory.input_registers_mut()[..3].copy_from_slice(&[1, 2, 3]);
    memory.discrete_inputs_mut()[5] = true;
    let (addr, frames) = recording_server(memory);
    let mut ctx = tokio_modbus::client::tcp::connect_slave(addr, Slave(1)).await.unwrap();

    ctx.write_multiple_registers(10, &[0xAAAA, 0xBBBB]).await.unwrap().unwrap();
    assert_eq!(ctx.read_holding_registers(10, 2).await.unwrap().unwrap(), [0xAAAA, 0xBBBB]);
    assert_eq!(ctx.read_input_registers(0, 3).await.unwrap().unwrap(), [1, 2, 3]);
    ctx.write_single_coil(3, true).await.unwrap().unwrap();
    ctx.write_multiple_coils(8, &[true, false, true]).await.unwrap().unwrap();
    let coils = ctx.read_coils(0, 11).await.unwrap().unwrap();
    assert_eq!(coils, [false, false, false, true, false, false, false, false, true, false, true]);
    assert!(ctx.read_discrete_inputs(0, 8).await.unwrap().unwrap()[5]);
    ctx.write_single_register(0, 0x12).await.unwrap().unwrap();
    ctx.masked_write_register(0, 0x00F2, 0x0025).await.unwrap().unwrap();
    let rw = ctx.read_write_multiple_registers(0, 1, 20, &[9]).await.unwrap().unwrap();
    assert_eq!(rw, [0x17]);
    assert_eq!(ctx.read_holding_registers(63, 2).await.unwrap(), Err(ExceptionCode::IllegalDataAddress));

    // Every request tokio-modbus sent is byte for byte what our client sends.
    let requests: [Request<'static>; 11] = [
        Request::write_multiple_registers(10, &[0xAAAA, 0xBBBB]).unwrap(),
        Request::read_holding_registers(10, 2).unwrap(),
        Request::read_input_registers(0, 3).unwrap(),
        Request::write_single_coil(3, true),
        Request::write_multiple_coils(8, &[true, false, true]).unwrap(),
        Request::read_coils(0, 11).unwrap(),
        Request::read_discrete_inputs(0, 8).unwrap(),
        Request::write_single_register(0, 0x12),
        Request::mask_write_register(0, 0x00F2, 0x0025),
        Request::read_write_multiple_registers(0, 1, 20, &[9]).unwrap(),
        Request::read_holding_registers(63, 2).unwrap(),
    ];
    let frames = frames.lock().unwrap();
    assert_eq!(frames.len(), requests.len());
    for (frame, request) in frames.iter().zip(&requests) {
        let tcp::Frame::Frame { header, .. } = tcp::decode(frame) else { panic!() };
        let mut out = [0; MAX_ADU];
        let n = Client::tcp().with_first_transaction(header.transaction).send(1, request, &mut out).unwrap();
        assert_eq!(out[..n], frame[..], "{request}");
    }
}

/// The simulator recipe from the README: our `TcpServer` over `Memory`, with tokio-modbus'
/// client, while the application changes a value under it.
#[tokio::test]
async fn their_client_against_our_tcp_server() {
    let device = Arc::new(Mutex::new(Mem::new()));
    let server = TcpServer::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let shared = Arc::clone(&device);
    thread::spawn(move || server.serve(&shared));

    let mut ctx = tokio_modbus::client::tcp::connect_slave(addr, Slave(1)).await.unwrap();
    ctx.write_multiple_registers(0, &[1, 2, 3]).await.unwrap().unwrap();
    assert_eq!(ctx.read_holding_registers(0, 3).await.unwrap().unwrap(), [1, 2, 3]);
    device.lock().unwrap().input_registers_mut()[7] = 0xBEEF;
    assert_eq!(ctx.read_input_registers(7, 1).await.unwrap().unwrap(), [0xBEEF]);
    assert_eq!(device.lock().unwrap().holding_registers()[..3], [1, 2, 3]);
    assert_eq!(ctx.read_coils(60, 8).await.unwrap(), Err(ExceptionCode::IllegalDataAddress));
}

/// A tokio-modbus service with 64 holding registers.
#[derive(Clone, Default)]
struct Registers(Arc<Mutex<Vec<u16>>>);

impl tokio_modbus::server::Service for Registers {
    type Request = tokio_modbus::Request<'static>;
    type Response = tokio_modbus::Response;
    type Exception = ExceptionCode;
    type Future = Ready<Result<Self::Response, Self::Exception>>;

    fn call(&self, request: Self::Request) -> Self::Future {
        use tokio_modbus::{Request as Q, Response as R};
        let mut regs = self.0.lock().unwrap();
        if regs.is_empty() {
            regs.resize(64, 0);
        }
        let range = |a: u16, n: usize| usize::from(a)..usize::from(a) + n;
        ready(match request {
            Q::ReadHoldingRegisters(a, n) => regs
                .get(range(a, n.into()))
                .map(|s| R::ReadHoldingRegisters(s.to_vec()))
                .ok_or(ExceptionCode::IllegalDataAddress),
            Q::WriteSingleRegister(a, v) => match regs.get_mut(usize::from(a)) {
                Some(slot) => {
                    *slot = v;
                    Ok(R::WriteSingleRegister(a, v))
                }
                None => Err(ExceptionCode::IllegalDataAddress),
            },
            Q::WriteMultipleRegisters(a, v) => match regs.get_mut(range(a, v.len())) {
                Some(slots) => {
                    slots.copy_from_slice(&v);
                    Ok(R::WriteMultipleRegisters(a, v.len() as u16))
                }
                None => Err(ExceptionCode::IllegalDataAddress),
            },
            _ => Err(ExceptionCode::IllegalFunction),
        })
    }
}

/// Run a tokio-modbus server (TCP or RTU over TCP) on its own runtime thread.
fn their_server(rtu_over_tcp: bool) -> SocketAddr {
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            let service = Registers::default();
            let new_service = move |_| Ok(Some(service.clone()));
            if rtu_over_tcp {
                use tokio_modbus::server::rtu_over_tcp::{Server, accept_tcp_connection};
                let on_connected = |stream, addr| {
                    let new_service = new_service.clone();
                    async move { accept_tcp_connection(stream, addr, new_service) }
                };
                Server::new(listener).serve(&on_connected, |_| {}).await.unwrap();
            } else {
                use tokio_modbus::server::tcp::{Server, accept_tcp_connection};
                let on_connected = |stream, addr| {
                    let new_service = new_service.clone();
                    async move { accept_tcp_connection(stream, addr, new_service) }
                };
                Server::new(listener).serve(&on_connected, |_| {}).await.unwrap();
            }
        });
    });
    rx.recv().unwrap()
}

#[test]
fn our_tcp_client_against_their_server() {
    let mut client = TcpClient::connect(their_server(false), 1).unwrap();
    client.write_multiple_registers(1, &[5, 6, 7]).unwrap();
    client.write_single_register(0, 4).unwrap();
    assert_eq!(client.read_holding_registers(0, 4).unwrap()[..], [4, 5, 6, 7]);
    let err = client.read_holding_registers(63, 2).unwrap_err();
    assert_eq!(err.exception(), Some(modbus_kit::Exception::IllegalDataAddress));
    assert_eq!(
        client.read_coils(0, 1).unwrap_err().exception(),
        Some(modbus_kit::Exception::IllegalFunction)
    );
}

#[test]
fn our_rtu_client_against_their_rtu_over_tcp_server() {
    let mut bus = RtuClient::over_tcp(their_server(true)).unwrap();
    bus.unit(1).write_multiple_registers(1, &[5, 6, 7]).unwrap();
    assert_eq!(bus.unit(1).read_holding_registers(1, 3).unwrap()[..], [5, 6, 7]);
    let err = bus.unit(1).read_holding_registers(63, 2).unwrap_err();
    assert_eq!(err.exception(), Some(modbus_kit::Exception::IllegalDataAddress));
}
