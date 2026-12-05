//! The async recipe: the sans-I/O `Client` driven by tokio, with a timeout and a late
//! reply. No async runtime is built into modbus-kit; this is the whole adapter.
//!
//! A built-in peer answers the first request too late; the second request still gets
//! its own answer, because the late one is recognised as stale.

use std::time::Duration;

use modbus_kit::client::{Client, Received};
use modbus_kit::{MAX_ADU, Request, tcp};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{sleep, timeout};

/// Why an exchange failed (printed with `Debug`).
#[derive(Debug)]
#[allow(dead_code)]
enum Failed {
    Timeout,
    Io(std::io::Error),
    Exception(modbus_kit::Exception),
    Protocol(modbus_kit::ProtocolError),
}

/// One exchange: send, then read until the answer, discarding anything else.
async fn exchange(
    client: &mut Client,
    stream: &mut TcpStream,
    buf: &mut Vec<u8>,
    request: &Request<'_>,
) -> Result<Vec<u16>, Failed> {
    let mut out = [0; MAX_ADU];
    let n = client.send(1, request, &mut out).expect("a valid request");
    stream.write_all(&out[..n]).await.map_err(Failed::Io)?;
    let answer = async {
        loop {
            match client.receive(buf) {
                Received::NeedMore => {
                    let mut chunk = [0; 256];
                    match stream.read(&mut chunk).await.map_err(Failed::Io)? {
                        0 => return Err(Failed::Io(std::io::ErrorKind::UnexpectedEof.into())),
                        n => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                Received::Reply { reply, consumed } => {
                    let result =
                        reply.result().map(|r| r.registers().map(|w| w.iter().collect()).unwrap_or_default());
                    buf.drain(..consumed);
                    return result.map_err(Failed::Exception);
                }
                Received::Invalid { error, consumed } => {
                    buf.drain(..consumed);
                    return Err(Failed::Protocol(error));
                }
                Received::Discarded { why, consumed } => {
                    println!("  discarded: {why}");
                    buf.drain(..consumed);
                }
                Received::Broken { length } => {
                    return Err(Failed::Protocol(modbus_kit::ProtocolError::BrokenStream { length }));
                }
            }
        }
    };
    let answer = timeout(Duration::from_millis(200), answer).await;
    answer.unwrap_or_else(|_elapsed| {
        client.abandon();
        Err(Failed::Timeout)
    })
}

/// A peer that answers every request with register value = transaction id, the first one
/// 300 ms late.
async fn slow_peer(listener: TcpListener) -> std::io::Result<()> {
    let (mut stream, _) = listener.accept().await?;
    let mut request = [0; 12];
    for delay in [300, 0] {
        stream.read_exact(&mut request).await?;
        sleep(Duration::from_millis(delay)).await;
        let transaction = u16::from_be_bytes([request[0], request[1]]);
        let [hi, lo] = transaction.to_be_bytes();
        let mut out = [0; MAX_ADU];
        let n = tcp::encode(transaction, 1.into(), &[0x03, 0x02, hi, lo], &mut out).expect("fits");
        stream.write_all(&out[..n]).await?;
    }
    sleep(Duration::from_millis(100)).await;
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(slow_peer(listener));

    let mut stream = TcpStream::connect(addr).await?;
    stream.set_nodelay(true)?;
    let (mut client, mut buf) = (Client::tcp(), Vec::new());
    let request = Request::read_holding_registers(0, 1)?;

    println!("first:  {:?}", exchange(&mut client, &mut stream, &mut buf, &request).await);
    let second = exchange(&mut client, &mut stream, &mut buf, &request).await;
    println!("second: {second:?}");
    assert!(matches!(second.as_deref(), Ok([1])), "the answer to transaction 1, not the late 0");
    Ok(())
}
