#![no_std]
#![doc = include_str!("../README.md")]
#![cfg_attr(docsrs, feature(doc_cfg))]
// Decoding untrusted bytes must never panic: no indexing, unwrap, expect or panic outside tests.
#![cfg_attr(
    not(test),
    deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

#[cfg(any(feature = "std", test))]
extern crate std;

pub mod client;
mod fmt;
pub mod pdu;
pub mod rtu;
pub mod server;
pub mod tcp;
mod unit;
pub mod words;

#[cfg(panic_check)]
#[doc(hidden)]
pub mod panic_check;

#[cfg(feature = "std")]
pub mod blocking;

pub use fmt::{Escaped, Hex, hex};
pub use pdu::{Exception, FunctionCode, InvalidRequest, MAX_PDU, ProtocolError, Request, Response, Span};
pub use rtu::crc16;
pub use unit::UnitId;
pub use words::WordOrder;

#[cfg(feature = "std")]
pub use blocking::{Error, RtuClient, RtuServer, TcpClient, TcpServer};

/// The largest frame of any framing (Modbus TCP: 7-byte header and a 253-byte PDU). A
/// buffer this long always holds one frame.
pub const MAX_ADU: usize = tcp::MAX_ADU;

/// The site's examples, compiled and run as doctests like the README's.
#[cfg(all(doctest, feature = "std"))]
mod site {
    #[doc = include_str!("../site/content/docs/async-and-embedded.md")]
    struct AsyncAndEmbedded;
    #[doc = include_str!("../site/content/docs/basics.md")]
    struct Basics;
    #[doc = include_str!("../site/content/docs/comparison.md")]
    struct Comparison;
    #[doc = include_str!("../site/content/docs/getting-started.md")]
    struct GettingStarted;
    #[doc = include_str!("../site/content/docs/interop.md")]
    struct Interop;
    #[doc = include_str!("../site/content/docs/rtu.md")]
    struct Rtu;
    #[doc = include_str!("../site/content/docs/security.md")]
    struct Security;
    #[doc = include_str!("../site/content/docs/server.md")]
    struct Server;
    #[doc = include_str!("../site/content/docs/status.md")]
    struct Status;
    #[doc = include_str!("../site/content/docs/troubleshooting.md")]
    struct Troubleshooting;
    #[doc = include_str!("../site/content/docs/values.md")]
    struct Values;
    #[doc = include_str!("../site/includes/snippet-tcp.md")]
    struct SnippetTcp;
    #[doc = include_str!("../site/includes/snippet-server.md")]
    struct SnippetServer;
}
