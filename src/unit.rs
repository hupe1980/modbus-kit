//! The unit identifier (TCP) or server address (serial line).

use core::fmt;

/// Which device a request is for: the MBAP unit identifier on TCP, the server address on
/// a serial line.
///
/// On TCP any value is a plain unit; a device directly on the network usually answers
/// `0xFF`, `0` or whatever its manual says (SMA uses 3 and 126). On RTU, 0 is broadcast,
/// 1–247 are devices and 248–255 are reserved.
///
/// ```
/// use modbus_kit::UnitId;
///
/// let unit: UnitId = 17.into();
/// assert_eq!(unit, UnitId(17));
/// assert!(UnitId::BROADCAST.is_broadcast());
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct UnitId(pub u8);

impl UnitId {
    /// Address 0: a broadcast on a serial line, an ordinary unit on TCP.
    pub const BROADCAST: Self = Self(0);
    /// `0xFF`, the value the TCP implementation guide recommends for a device directly
    /// on the network.
    pub const DIRECT: Self = Self(0xFF);

    /// Whether this is address 0.
    pub const fn is_broadcast(self) -> bool {
        self.0 == 0
    }

    /// Whether this is reserved on a serial line (248–255).
    pub const fn is_reserved_on_serial(self) -> bool {
        self.0 >= 248
    }
}

impl From<u8> for UnitId {
    fn from(value: u8) -> Self {
        Self(value)
    }
}

impl From<UnitId> for u8 {
    fn from(unit: UnitId) -> Self {
        unit.0
    }
}

impl fmt::Display for UnitId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unit {}", self.0)
    }
}

/// A set of byte values (unit ids, object ids), without indexing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct ByteSet {
    low: u128,
    high: u128,
}

impl ByteSet {
    pub(crate) const EMPTY: Self = Self { low: 0, high: 0 };
    pub(crate) const ALL: Self = Self { low: u128::MAX, high: u128::MAX };

    /// Adds `value`; returns whether it was new.
    pub(crate) const fn insert(&mut self, value: u8) -> bool {
        let new = !self.contains(value);
        if value < 128 {
            self.low |= 1 << value;
        } else {
            self.high |= 1 << (value - 128);
        }
        new
    }

    pub(crate) const fn contains(&self, value: u8) -> bool {
        if value < 128 { self.low >> value & 1 == 1 } else { self.high >> (value - 128) & 1 == 1 }
    }
}
