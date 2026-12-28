//! The sans-I/O client: encodes requests into your buffer and matches the bytes you read
//! back to the request that is outstanding. It never touches I/O, time or the heap, so it
//! runs unchanged on a microcontroller, in an async runtime or under a fuzzer.
//!
//! ```
//! use modbus_kit::client::{Client, Received};
//! use modbus_kit::Request;
//!
//! let mut client = Client::tcp();
//! let mut out = [0; modbus_kit::MAX_ADU];
//! let n = client.send(1, &Request::read_holding_registers(40_000, 2)?, &mut out)?;
//! // … write out[..n] to the connection, read the reply into `rx` …
//! # let rx = [0x00, 0x00, 0x00, 0x00, 0x00, 0x07, 0x01, 0x03, 0x04, 0x53, 0x75, 0x6e, 0x53];
//! assert_eq!(&out[..n], [0, 0, 0, 0, 0, 6, 1, 0x03, 0x9c, 0x40, 0, 2]);
//!
//! let Received::Reply { reply, consumed } = client.receive(&rx) else { panic!() };
//! assert_eq!(consumed, rx.len());
//! assert_eq!(reply.result()?.registers().unwrap(), [0x5375, 0x6e53]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! One request is outstanding at a time. Matching is strict: on TCP the transaction id and
//! the unit must both match; anything else is reported as [`Received::Discarded`] with the
//! reason and never mistaken for the answer.

use core::fmt;

use crate::pdu::{EncodeError, Exception, Expect, InvalidRequest, Problem, ProtocolError, Request, Response};
use crate::unit::UnitId;
use crate::{rtu, tcp};

/// How many transaction ids behind the next one a reply still counts as stale (a late
/// answer to an abandoned request) rather than unsolicited.
const STALE_WINDOW: u16 = 256;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Framing {
    Tcp,
    Rtu,
    RtuOverTcp,
}

#[derive(Clone, Copy, Debug)]
struct Outstanding {
    transaction: u16,
    unit: UnitId,
    expect: Expect,
    /// The frame sent, while its local echo is still to come.
    echo: Option<Echo>,
}

/// A sent RTU frame, told by its length and checksum.
#[derive(Clone, Copy, Debug)]
struct Echo {
    len: usize,
    crc: [u8; 2],
}

/// A Modbus client's protocol state. See the [module documentation](self).
#[derive(Clone, Debug)]
pub struct Client {
    framing: Framing,
    next: u16,
    local_echo: bool,
    waiting: Option<Outstanding>,
}

impl Client {
    /// A Modbus TCP client. Unit 0 is an ordinary unit on TCP, not a broadcast.
    pub const fn tcp() -> Self {
        Self { framing: Framing::Tcp, next: 0, local_echo: false, waiting: None }
    }

    /// A Modbus RTU client for a serial line. Unit 0 broadcasts a write; nothing is awaited.
    pub const fn rtu() -> Self {
        Self { framing: Framing::Rtu, next: 0, local_echo: false, waiting: None }
    }

    /// RTU framing over a TCP connection (a serial gateway in transparent mode).
    pub const fn rtu_over_tcp() -> Self {
        Self { framing: Framing::RtuOverTcp, next: 0, local_echo: false, waiting: None }
    }

    /// Start transaction ids at `id` instead of 0 (TCP).
    #[must_use]
    pub const fn with_first_transaction(mut self, id: u16) -> Self {
        self.next = id;
        self
    }

    /// The RS-485 adapter hears its own transmission (RTU): the frame sent comes back
    /// first and is reported as [`Discard::Echo`]; only what follows can be the answer.
    ///
    /// Without this, the echo of a single write (05, 06) or a mask write (22) passes for
    /// the answer, because the specification's reply repeats the request: a write to a
    /// device that is not there looks successful.
    #[must_use]
    pub const fn with_local_echo(mut self) -> Self {
        self.local_echo = true;
        self
    }

    /// Encode `request` for `unit` into `out` and remember it; returns the frame length.
    /// [`crate::MAX_ADU`] bytes always suffice.
    ///
    /// On the RTU framings, unit 0 broadcasts: only writes may be broadcast, and nothing is
    /// awaited afterwards. Units 248–255 are reserved there and refused.
    pub fn send(
        &mut self,
        unit: impl Into<UnitId>,
        request: &Request<'_>,
        out: &mut [u8],
    ) -> Result<usize, SendError> {
        let unit = unit.into();
        if self.waiting.is_some() {
            return Err(SendError::Busy);
        }
        request.validate()?;
        let serial = self.framing != Framing::Tcp;
        if serial && unit.is_reserved_on_serial() {
            return Err(SendError::Invalid(InvalidRequest::new(
                request.function(),
                Problem::ReservedUnit(unit.0),
            )));
        }
        let broadcast = serial && unit.is_broadcast();
        if broadcast && !request.may_broadcast() {
            return Err(SendError::Invalid(InvalidRequest::new(request.function(), Problem::BroadcastRead)));
        }
        let offset = if serial { 1 } else { tcp::HEADER_LEN };
        let pdu_out = out.get_mut(offset..).unwrap_or(&mut []);
        let pdu_len = request.encode(pdu_out).map_err(|e| SendError::from_encode(e, offset))?;
        let transaction = self.next;
        let len =
            if serial { rtu::seal(unit, pdu_len, out) } else { tcp::seal(transaction, unit, pdu_len, out) }
                .map_err(|e| SendError::from_encode(e, 0))?;
        if !serial {
            self.next = self.next.wrapping_add(1);
        }
        if !broadcast {
            let crc = out.get(..len).and_then(<[u8]>::last_chunk::<2>);
            let echo = crc.filter(|_| serial && self.local_echo).map(|&crc| Echo { len, crc });
            self.waiting = Some(Outstanding { transaction, unit, expect: Expect::of(request), echo });
        }
        Ok(len)
    }

    /// Match the bytes received so far against the outstanding request. Call it after every
    /// read with everything not yet consumed; drop `consumed` bytes after anything but
    /// [`Received::NeedMore`].
    pub fn receive<'b>(&mut self, buf: &'b [u8]) -> Received<'b> {
        match self.framing {
            Framing::Tcp => self.receive_tcp(buf),
            Framing::Rtu | Framing::RtuOverTcp => self.receive_rtu(buf),
        }
    }

    /// The line has been quiet for at least 3.5 characters (RTU): whatever is buffered is
    /// all there is. Completes a reply to a user-defined function (whose length only
    /// silence tells) and, on a serial line, clears a partial frame that will never
    /// complete. Over TCP a pause is the network, so a partial frame keeps waiting. On
    /// Modbus TCP the same as [`Self::receive`].
    pub fn idle<'b>(&mut self, buf: &'b [u8]) -> Received<'b> {
        let received = self.receive(buf);
        if self.framing == Framing::Tcp || !matches!(received, Received::NeedMore) || buf.is_empty() {
            return received;
        }
        let consumed = buf.len();
        let Some(waiting) = self.waiting else {
            return Received::Discarded { why: Discard::NotAwaiting, consumed };
        };
        // Over TCP a pause is the network, not the end of a frame: only a reply whose
        // length nothing announces (a custom function) is completed by silence.
        if self.framing == Framing::RtuOverTcp && !matches!(waiting.expect, Expect::Custom { .. }) {
            return received;
        }
        let frame = rtu::parts(buf).filter(|_| rtu::intact(buf) && waiting.echo.is_none());
        let Some((unit, pdu)) = frame else {
            if self.framing == Framing::RtuOverTcp {
                return received;
            }
            return Received::Discarded { why: Discard::Noise, consumed };
        };
        if unit != waiting.unit {
            return Received::Discarded {
                why: Discard::ForeignUnit { unit, expected: waiting.unit },
                consumed,
            };
        }
        self.finish(waiting, None, pdu, consumed)
    }

    /// Stop waiting for the outstanding request (after a timeout). A late answer to it is
    /// then reported as [`Discard::Stale`] (TCP) or [`Discard::NotAwaiting`] (RTU).
    pub fn abandon(&mut self) {
        self.waiting = None;
    }

    /// Whether a request is outstanding.
    pub const fn is_waiting(&self) -> bool {
        self.waiting.is_some()
    }

    fn receive_tcp<'b>(&mut self, buf: &'b [u8]) -> Received<'b> {
        let (header, pdu, consumed) = match tcp::decode(buf) {
            tcp::Frame::NeedMore => return Received::NeedMore,
            tcp::Frame::Broken { length } => return Received::Broken { length },
            tcp::Frame::Frame { header, pdu, consumed } => (header, pdu, consumed),
        };
        let discard = |why| Received::Discarded { why, consumed };
        if header.protocol != 0 {
            return discard(Discard::NotModbus { protocol: header.protocol });
        }
        let transaction = header.transaction;
        let waiting = match self.waiting {
            Some(w) if w.transaction == transaction => w,
            _ => {
                let behind = self.next.wrapping_sub(transaction);
                return discard(if (1..=STALE_WINDOW).contains(&behind) {
                    Discard::Stale { transaction }
                } else {
                    Discard::Unsolicited { transaction }
                });
            }
        };
        if header.unit != waiting.unit {
            return discard(Discard::ForeignUnit { unit: header.unit, expected: waiting.unit });
        }
        self.finish(waiting, Some(transaction), pdu, consumed)
    }

    fn receive_rtu<'b>(&mut self, buf: &'b [u8]) -> Received<'b> {
        let Some((&first, rest)) = buf.split_first() else {
            return Received::NeedMore;
        };
        let Some(waiting) = self.waiting else {
            return Received::Discarded { why: Discard::NotAwaiting, consumed: buf.len() };
        };
        let noise = Received::Discarded { why: Discard::Noise, consumed: 1 };
        if let Some(echo) = waiting.echo {
            let Some(frame) = buf.get(..echo.len) else {
                return Received::NeedMore;
            };
            if !rtu::intact(frame) || !frame.ends_with(&echo.crc) {
                return noise;
            }
            self.waiting = Some(Outstanding { echo: None, ..waiting });
            return Received::Discarded { why: Discard::Echo, consumed: echo.len };
        }
        if first != waiting.unit.0 {
            return noise;
        }
        let pdu_len = match waiting.expect.pdu_len(rest) {
            Err(()) => return noise,
            Ok(None) => return Received::NeedMore,
            Ok(Some(n)) => n,
        };
        let total = 1 + pdu_len + 2;
        if total > rtu::MAX_ADU {
            return noise;
        }
        let Some(frame) = buf.get(..total) else {
            return Received::NeedMore;
        };
        let Some((_, pdu)) = rtu::parts(frame).filter(|_| rtu::intact(frame)) else {
            return Received::Discarded { why: Discard::Crc, consumed: 1 };
        };
        self.finish(waiting, None, pdu, total)
    }

    fn finish<'b>(
        &mut self,
        waiting: Outstanding,
        transaction: Option<u16>,
        pdu: &'b [u8],
        consumed: usize,
    ) -> Received<'b> {
        self.waiting = None;
        match waiting.expect.decode(pdu) {
            Ok(result) => {
                Received::Reply { reply: Reply { unit: waiting.unit, transaction, result }, consumed }
            }
            Err(error) => Received::Invalid { error, consumed },
        }
    }
}

/// Why [`Client::send`] refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum SendError {
    /// A request is outstanding; receive its reply or [`Client::abandon`] it first.
    Busy,
    /// The request breaks the specification.
    Invalid(InvalidRequest),
    /// `out` is too small; [`crate::MAX_ADU`] bytes always suffice.
    BufferTooSmall {
        /// The bytes needed.
        needed: usize,
    },
}

impl SendError {
    fn from_encode(e: EncodeError, offset: usize) -> Self {
        match e {
            EncodeError::Invalid(e) => Self::Invalid(e),
            EncodeError::BufferTooSmall { needed } => Self::BufferTooSmall { needed: needed + offset },
            EncodeError::PduLength { len } => Self::BufferTooSmall { needed: len + offset },
        }
    }
}

impl From<InvalidRequest> for SendError {
    fn from(e: InvalidRequest) -> Self {
        Self::Invalid(e)
    }
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("a request is still outstanding"),
            Self::Invalid(e) => e.fmt(f),
            Self::BufferTooSmall { needed } => write!(f, "output buffer too small: {needed} bytes needed"),
        }
    }
}

impl core::error::Error for SendError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Invalid(e) => Some(e),
            _ => None,
        }
    }
}

/// What [`Client::receive`] made of the bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[must_use]
pub enum Received<'b> {
    /// Not enough bytes yet: read more, then call again with all of them.
    NeedMore,
    /// The answer to the outstanding request: a response or the device's exception.
    Reply {
        /// The answer.
        reply: Reply<'b>,
        /// Bytes it took.
        consumed: usize,
    },
    /// The answer to the outstanding request, but it breaks the protocol. The request is no
    /// longer outstanding.
    Invalid {
        /// What is wrong.
        error: ProtocolError,
        /// Bytes it took.
        consumed: usize,
    },
    /// Bytes that are not the answer; the request stays outstanding.
    Discarded {
        /// Why.
        why: Discard,
        /// Bytes to drop.
        consumed: usize,
    },
    /// TCP: a length field outside 2–254. No frame boundary can be found any more; close
    /// the connection.
    Broken {
        /// The length field.
        length: u16,
    },
}

/// An answer to the outstanding request.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Reply<'b> {
    unit: UnitId,
    transaction: Option<u16>,
    result: Result<Response<'b>, Exception>,
}

impl<'b> Reply<'b> {
    /// The unit that answered.
    pub const fn unit(&self) -> UnitId {
        self.unit
    }

    /// The transaction id (TCP).
    pub const fn transaction(&self) -> Option<u16> {
        self.transaction
    }

    /// The response, or the device's exception.
    pub const fn result(&self) -> Result<Response<'b>, Exception> {
        self.result
    }
}

/// Why received bytes were not the answer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum Discard {
    /// TCP: a late answer to an earlier, abandoned request.
    Stale {
        /// Its transaction id.
        transaction: u16,
    },
    /// TCP: a transaction id this client did not send recently.
    Unsolicited {
        /// Its transaction id.
        transaction: u16,
    },
    /// The right transaction (TCP) or a whole frame (RTU) from another unit.
    ForeignUnit {
        /// The unit in the frame.
        unit: UnitId,
        /// The unit asked.
        expected: UnitId,
    },
    /// TCP: a protocol id other than 0.
    NotModbus {
        /// The protocol id.
        protocol: u16,
    },
    /// RTU: a frame whose CRC is wrong; one byte is dropped to find the next frame.
    Crc,
    /// RTU: a byte that cannot start the answer.
    Noise,
    /// RTU: nothing is outstanding, so everything received is dropped.
    NotAwaiting,
    /// RTU: the request itself, heard back from an RS-485 adapter that echoes
    /// ([`Client::with_local_echo`]).
    Echo,
    /// The beginning of a frame whose rest never came. Reported by the blocking clients
    /// when the timeout ends the wait.
    Incomplete,
}

impl fmt::Display for Discard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Stale { transaction } => write!(f, "late reply to abandoned transaction {transaction}"),
            Self::Unsolicited { transaction } => write!(f, "reply to unknown transaction {transaction}"),
            Self::ForeignUnit { unit, expected } => write!(f, "reply from {unit} where {expected} was asked"),
            Self::NotModbus { protocol } => write!(f, "protocol id {protocol} is not Modbus"),
            Self::Crc => f.write_str("CRC mismatch"),
            Self::Noise => f.write_str("noise on the line"),
            Self::NotAwaiting => f.write_str("no request outstanding"),
            Self::Echo => f.write_str("the adapter echoes requests (use with_local_echo)"),
            Self::Incomplete => f.write_str("the reply was cut short"),
        }
    }
}
