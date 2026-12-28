//! Monomorphic instances of the generic code, so the panic-free scan (`just panic-free`)
//! sees the server and the handler. Built only with `--cfg panic_check`.

use crate::client::{Client, Received};
use crate::server::{Memory, Served, Server};
use crate::{MAX_ADU, Request, UnitId};

#[inline(never)]
pub fn panic_check_server(buf: &[u8; MAX_ADU], len: usize, out: &mut [u8; MAX_ADU]) -> usize {
    let mut memory = Memory::<64, 64, 64, 64>::new().with_device_identification("a", "b", "c");
    let buf = buf.get(..len).unwrap_or_default();
    let mut served = 0;
    for mut server in [Server::tcp(), Server::rtu(1).unwrap_or(Server::tcp())] {
        let a = server.receive(buf, &mut memory, out);
        let b = server.idle(buf, &mut memory, out);
        for s in [a, b] {
            if let Served::Reply { len, .. } = s {
                served += len;
            }
        }
    }
    served
}

#[inline(never)]
pub fn panic_check_client(buf: &[u8; MAX_ADU], len: usize, out: &mut [u8; MAX_ADU]) -> usize {
    let buf = buf.get(..len).unwrap_or_default();
    let mut total = 0;
    let clients = [Client::tcp(), Client::rtu(), Client::rtu().with_local_echo()];
    for (mut client, function) in clients.into_iter().zip([3u8, 0x18, 3]) {
        let request = match function {
            3 => Request::read_holding_registers(0, 2),
            _ => Request::custom(function, &[0, 0]),
        };
        if let Ok(request) = request {
            total += client.send(UnitId(1), &request, out).unwrap_or(0);
        }
        if let Received::Reply { consumed, .. } = client.receive(buf) {
            total += consumed;
        }
        if let Received::Reply { consumed, .. } = client.idle(buf) {
            total += consumed;
        }
    }
    total
}
