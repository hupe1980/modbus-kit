//! Every limit at, below and above, on construction, encoding and server-side decoding.
//! Limits are refused, never clamped.

mod support;

use modbus_kit::pdu::{
    EncodeError, MAX_READ_BITS, MAX_READ_REGISTERS, MAX_READ_WRITE_READ, MAX_READ_WRITE_WRITE,
    MAX_WRITE_BITS, MAX_WRITE_REGISTERS, Problem, ReadDeviceIdCode, Words,
};
use modbus_kit::{Exception, FunctionCode, InvalidRequest, MAX_PDU, Request, Span};
use support::hex;

type Read = fn(u16, u16) -> Result<Request<'static>, InvalidRequest>;

const READS: [(Read, u16); 4] = [
    (Request::read_coils, MAX_READ_BITS),
    (Request::read_discrete_inputs, MAX_READ_BITS),
    (Request::read_holding_registers, MAX_READ_REGISTERS),
    (Request::read_input_registers, MAX_READ_REGISTERS),
];

#[test]
fn reads_accept_1_to_max_and_refuse_0_and_max_plus_1() {
    for (read, max) in READS {
        assert!(read(0, 1).is_ok());
        assert!(read(0, max).is_ok());
        let zero = read(0, 0).unwrap_err();
        assert_eq!(zero.problem, Problem::Count { count: 0, min: 1, max: max.into() });
        let over = read(0, max + 1).unwrap_err();
        assert_eq!(over.problem, Problem::Count { count: usize::from(max) + 1, min: 1, max: max.into() });
    }
}

#[test]
fn reads_refuse_a_range_past_0xffff() {
    for (read, _) in READS {
        assert!(read(0xFFFF, 1).is_ok());
        assert!(read(0xFFFE, 2).is_ok());
        assert_eq!(
            read(0xFFFF, 2).unwrap_err().problem,
            Problem::AddressOverflow { address: 0xFFFF, count: 2 }
        );
    }
}

#[test]
fn writes_accept_1_to_max_and_refuse_more() {
    let coils = vec![true; usize::from(MAX_WRITE_BITS) + 1];
    assert!(Request::write_multiple_coils(0, &coils[..1968]).is_ok());
    assert!(Request::write_multiple_coils(0, &coils[..]).is_err());
    assert!(Request::write_multiple_coils(0, &coils[..0]).is_err());
    let regs = vec![7u16; usize::from(MAX_WRITE_REGISTERS) + 1];
    assert!(Request::write_multiple_registers(0, &regs[..123]).is_ok());
    assert!(Request::write_multiple_registers(0, &regs[..]).is_err());
    assert!(Request::write_multiple_registers(0, &regs[..0]).is_err());
    assert!(Request::write_multiple_registers(0xFFFF, &regs[..2]).is_err());
}

#[test]
fn read_write_limits_are_125_and_121() {
    let regs = vec![1u16; usize::from(MAX_READ_WRITE_WRITE) + 1];
    assert!(Request::read_write_multiple_registers(0, MAX_READ_WRITE_READ, 0, &regs[..121]).is_ok());
    assert!(Request::read_write_multiple_registers(0, MAX_READ_WRITE_READ + 1, 0, &regs[..1]).is_err());
    assert!(Request::read_write_multiple_registers(0, 1, 0, &regs[..]).is_err());
    assert!(Request::read_write_multiple_registers(0, 0, 0, &regs[..1]).is_err());
}

#[test]
fn a_hand_built_invalid_request_is_not_encoded() {
    let span = Span::new(0, 126).unwrap();
    let request = Request::ReadHoldingRegisters(span);
    let mut out = [0; 253];
    assert!(matches!(request.encode(&mut out), Err(EncodeError::Invalid(_))));
    let too_long = [0u8; MAX_PDU];
    assert!(Request::custom(0x41, &too_long[..252]).is_ok());
    let err = Request::custom(0x41, &too_long).unwrap_err();
    assert_eq!(err.problem, Problem::PduTooLong { len: 254 });
}

#[test]
fn custom_refuses_typed_exception_and_zero_codes() {
    for code in [0x00, 0x03, 0x10, 0x83, 0xFF] {
        assert_eq!(Request::custom(code, &[]).unwrap_err().problem, Problem::CustomFunction(code));
    }
    assert_eq!(Request::custom(0x2B, &[0x0E, 1, 0]).unwrap_err().problem, Problem::CustomFunction(0x2B));
    assert!(Request::custom(0x2B, &[0x0D]).is_ok(), "CANopen MEI 13 is not device identification");
}

#[test]
fn a_small_buffer_is_an_error_not_a_panic() {
    let request = Request::read_holding_registers(0, 1).unwrap();
    for len in 0..5 {
        let mut out = vec![0; len];
        assert_eq!(request.encode(&mut out), Err(EncodeError::BufferTooSmall { needed: len + 1 }));
    }
}

#[test]
fn messages_name_function_limit_and_value() {
    let e = Request::read_holding_registers(0, 126).unwrap_err();
    assert_eq!(e.to_string(), "read holding registers (0x03): count 126 exceeds the maximum of 125");
    let e = Request::read_coils(0, 0).unwrap_err();
    assert_eq!(e.to_string(), "read coils (0x01): count 0 is below the minimum of 1");
    let e = Request::read_input_registers(0xFFFF, 2).unwrap_err();
    assert_eq!(e.to_string(), "read input registers (0x04): address 65535 + count 2 runs past 0xFFFF");
    assert_eq!(Exception::from(0x0B).to_string(), "gateway target device failed to respond (0x0b)");
    assert_eq!(FunctionCode(0x2B).to_string(), "encapsulated interface (0x2b)");
}

#[test]
fn requests_display_on_one_line() {
    let cases: [(Request<'_>, &str); 8] = [
        (Request::read_holding_registers(40_000, 1).unwrap(), "read 1 holding register at 40000"),
        (Request::read_coils(0, 8).unwrap(), "read 8 coils at 0"),
        (Request::write_single_coil(3, true), "switch coil 3 on"),
        (Request::write_single_register(40_100, 50), "write 50 to holding register 40100"),
        (Request::write_multiple_registers(40_100, &[50, 1]).unwrap(), "write 2 holding registers at 40100"),
        (Request::write_multiple_coils(7, &[true]).unwrap(), "write 1 coil at 7"),
        (
            Request::read_write_multiple_registers(0, 1, 9, &[5]).unwrap(),
            "write 1 holding register at 9, then read 1 holding register at 0",
        ),
        (
            Request::read_device_identification(ReadDeviceIdCode::Basic, 0),
            "read device identification (basic) from object 0x00",
        ),
    ];
    for (request, text) in cases {
        assert_eq!(request.to_string(), text);
    }
}

#[test]
fn read_only_and_write_per_function() {
    let regs = [1u16];
    let read_only = [
        Request::read_coils(0, 1).unwrap(),
        Request::read_discrete_inputs(0, 1).unwrap(),
        Request::read_holding_registers(0, 1).unwrap(),
        Request::read_input_registers(0, 1).unwrap(),
        Request::read_device_identification(ReadDeviceIdCode::Basic, 0),
    ];
    let writes = [
        Request::write_single_coil(0, true),
        Request::write_single_register(0, 1),
        Request::write_multiple_coils(0, &[true]).unwrap(),
        Request::write_multiple_registers(0, &regs).unwrap(),
        Request::mask_write_register(0, 1, 1),
        Request::read_write_multiple_registers(0, 1, 0, &regs).unwrap(),
    ];
    assert!(read_only.iter().all(|r| r.is_read_only() && !r.is_write()));
    assert!(writes.iter().all(|r| r.is_write() && !r.is_read_only()));
    let custom = Request::custom(0x41, &[]).unwrap();
    assert!(!custom.is_read_only() && !custom.is_write(), "a custom function is neither, to be safe");
}

#[test]
fn server_decoding_answers_in_the_specifications_order() {
    // Unknown function → 01, wrong quantity → 03, range past 0xFFFF → 02.
    assert_eq!(Request::decode(&hex("80")), Err(Exception::IllegalFunction));
    assert_eq!(Request::decode(&hex("03 00 00 00 7E")), Err(Exception::IllegalDataValue));
    assert_eq!(Request::decode(&hex("03 00 00 00 00")), Err(Exception::IllegalDataValue));
    assert_eq!(Request::decode(&hex("03 FF FF 00 02")), Err(Exception::IllegalDataAddress));
    assert_eq!(Request::decode(&hex("03 FF FF 00 7E")), Err(Exception::IllegalDataValue), "03 before 02");
    assert_eq!(Request::decode(&hex("03 00 00 00")), Err(Exception::IllegalDataValue));
    assert_eq!(Request::decode(&hex("05 00 00 12 34")), Err(Exception::IllegalDataValue));
    assert_eq!(Request::decode(&hex("0F 00 00 00 09 01 FF")), Err(Exception::IllegalDataValue), "byte count");
    assert_eq!(Request::decode(&hex("10 00 00 00 01 02 00")), Err(Exception::IllegalDataValue), "short data");
    assert_eq!(Request::decode(&hex("2B 0E 05 00")), Err(Exception::IllegalDataValue), "read device id code");
    assert!(matches!(Request::decode(&hex("41 01 02")), Ok(Request::Custom { function: 0x41, .. })));
    let mut long = vec![0x41; 254];
    assert_eq!(Request::decode(&long), Err(Exception::IllegalDataValue), "a PDU is at most 253 bytes");
    long.pop();
    assert!(Request::decode(&long).is_ok());
}

#[test]
fn words_beyond_125_registers_are_too_many() {
    let regs = vec![0u16; 126];
    assert!(modbus_kit::pdu::Registers::try_from(Words::from(&regs[..])).is_err());
    assert!(modbus_kit::pdu::Registers::try_from(Words::from(&regs[..125])).is_ok());
}

#[test]
fn a_response_outside_its_function_range_is_refused() {
    use modbus_kit::Response;
    use modbus_kit::pdu::{Bits, EncodeError, Words};
    let mut out = [0; 300];
    let packed = [0u8; 251];
    let too_many = Response::ReadCoils(Bits::from_packed(&packed, 2008).unwrap());
    let Err(EncodeError::Invalid(e)) = too_many.encode(&mut out) else { panic!() };
    assert_eq!(e.to_string(), "read coils (0x01): count 2008 exceeds the maximum of 2000");
    let none = Response::ReadHoldingRegisters(Words::from(&[][..]));
    assert!(matches!(none.encode(&mut out), Err(EncodeError::Invalid(_))));
    let none = Response::WriteMultipleRegisters { address: 0, count: 124 };
    assert!(matches!(none.encode(&mut out), Err(EncodeError::Invalid(_))));
}

#[test]
fn padding_bits_go_out_as_zero_whatever_the_input() {
    let bits = modbus_kit::pdu::Bits::from_packed(&[0xFF], 3).unwrap();
    let mut out = [0; MAX_PDU];
    let n = Request::write_multiple_coils(0, bits).unwrap().encode(&mut out).unwrap();
    assert_eq!(&out[..n], hex("0F 00 00 00 03 01 07"));
    let n = modbus_kit::Response::ReadCoils(bits).encode(&mut out).unwrap();
    assert_eq!(&out[..n], hex("01 01 07"));
}

#[test]
fn a_vec_is_accepted_where_a_slice_is() {
    let regs = vec![1u16, 2];
    let coils = vec![true, false];
    assert!(Request::write_multiple_registers(0, &regs).is_ok());
    assert!(Request::write_multiple_coils(0, &coils).is_ok());
}

#[test]
fn acknowledge_is_not_retryable_busy_is() {
    assert!(!Exception::Acknowledge.is_retryable(), "the device is still executing it");
    assert!(Exception::ServerDeviceBusy.is_retryable());
}
