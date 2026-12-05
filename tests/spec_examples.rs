//! The examples of the application protocol specification ([AP §6]), byte for byte, in
//! both directions: encode the request, decode it as a server; encode the response,
//! decode it against the request.

mod support;

use modbus_kit::pdu::{DeviceIdentification, ReadDeviceIdCode, Words};
use modbus_kit::{Exception, Request, Response};
use support::hex;

/// Encode `request`, compare with `pdu`, decode it back as a server.
fn request(request: Request<'_>, pdu: &str) {
    let pdu = hex(pdu);
    let mut out = [0; 253];
    let n = request.encode(&mut out).unwrap();
    assert_eq!(out[..n], pdu, "{request}");
    assert_eq!(Request::decode(&pdu).unwrap(), request);
}

/// Decode `pdu` against `request`, encode the result, compare.
fn response<'a>(pdu: &'a [u8], request: &Request<'_>) -> Response<'a> {
    let response = Response::decode(pdu, request).unwrap().unwrap();
    let mut out = [0; 253];
    let n = response.encode(&mut out).unwrap();
    assert_eq!(out[..n], *pdu);
    response
}

#[test]
fn read_coils_20_to_38() {
    let req = Request::read_coils(19, 19).unwrap();
    request(req, "01 00 13 00 13");
    let pdu = hex("01 03 CD 6B 05");
    let bits = response(&pdu, &req).bits().unwrap();
    let on: Vec<usize> = bits.iter().enumerate().filter(|(_, b)| *b).map(|(i, _)| i + 20).collect();
    assert_eq!(on, [20, 22, 23, 26, 27, 28, 29, 31, 33, 34, 36, 38]);
}

#[test]
fn read_discrete_inputs_197_to_218() {
    let req = Request::read_discrete_inputs(196, 22).unwrap();
    request(req, "02 00 C4 00 16");
    let pdu = hex("02 03 AC DB 35");
    assert_eq!(response(&pdu, &req).bits().unwrap().len(), 22);
}

#[test]
fn read_holding_registers_108_to_110() {
    let req = Request::read_holding_registers(107, 3).unwrap();
    request(req, "03 00 6B 00 03");
    let pdu = hex("03 06 02 2B 00 00 00 64");
    assert_eq!(response(&pdu, &req).registers().unwrap(), [555, 0, 100]);
}

#[test]
fn read_input_register_9() {
    let req = Request::read_input_registers(8, 1).unwrap();
    request(req, "04 00 08 00 01");
    let pdu = hex("04 02 00 0A");
    assert_eq!(response(&pdu, &req).registers().unwrap(), [10]);
}

#[test]
fn write_single_coil_173_on() {
    let req = Request::write_single_coil(172, true);
    request(req, "05 00 AC FF 00");
    let pdu = hex("05 00 AC FF 00");
    assert_eq!(response(&pdu, &req), Response::WriteSingleCoil { address: 172, value: true });
}

#[test]
fn write_single_register_2() {
    let req = Request::write_single_register(1, 3);
    request(req, "06 00 01 00 03");
    let pdu = hex("06 00 01 00 03");
    assert_eq!(response(&pdu, &req), Response::WriteSingleRegister { address: 1, value: 3 });
}

#[test]
fn write_multiple_coils_20_to_29() {
    let values = [true, false, true, true, false, false, true, true, true, false];
    let req = Request::write_multiple_coils(19, &values).unwrap();
    request(req, "0F 00 13 00 0A 02 CD 01");
    let pdu = hex("0F 00 13 00 0A");
    assert_eq!(response(&pdu, &req), Response::WriteMultipleCoils { address: 19, count: 10 });
}

#[test]
fn write_multiple_registers_2_and_3() {
    let req = Request::write_multiple_registers(1, &[0x000A, 0x0102]).unwrap();
    request(req, "10 00 01 00 02 04 00 0A 01 02");
    let pdu = hex("10 00 01 00 02");
    assert_eq!(response(&pdu, &req), Response::WriteMultipleRegisters { address: 1, count: 2 });
}

#[test]
fn mask_write_register_5() {
    let req = Request::mask_write_register(4, 0x00F2, 0x0025);
    request(req, "16 00 04 00 F2 00 25");
    let pdu = hex("16 00 04 00 F2 00 25");
    response(&pdu, &req);
    // The specification's worked result: 0x12 masked becomes 0x17.
    assert_eq!((0x12 & 0x00F2) | (0x0025 & !0x00F2), 0x17);
}

#[test]
fn read_write_multiple_registers() {
    let req = Request::read_write_multiple_registers(3, 6, 14, &[0x00FF, 0x00FF, 0x00FF]).unwrap();
    request(req, "17 00 03 00 06 00 0E 00 03 06 00 FF 00 FF 00 FF");
    let pdu = hex("17 0C 00 FE 0A CD 00 01 00 03 00 0D 00 FF");
    let regs = response(&pdu, &req).registers().unwrap();
    assert_eq!(regs, [0x00FE, 0x0ACD, 0x0001, 0x0003, 0x000D, 0x00FF]);
}

#[test]
fn read_device_identification_basic() {
    let req = Request::read_device_identification(ReadDeviceIdCode::Basic, 0);
    request(req, "2B 0E 01 00");
    let mut pdu = hex("2B 0E 01 01 00 00 03");
    for (id, value) in [(0u8, "Company identification"), (1, "Product code XX"), (2, "V2.11")] {
        pdu.extend([id, value.len() as u8]);
        pdu.extend(value.as_bytes());
    }
    let Response::ReadDeviceIdentification(id) = response(&pdu, &req) else { panic!() };
    assert_eq!((id.conformity, id.more_follows, id.objects().count()), (0x01, false, 3));
    assert_eq!(id.get(2), Some(&b"V2.11"[..]));
    assert_eq!(id.objects().next().unwrap().value_text().to_string(), "Company identification");
    let _: DeviceIdentification<'_> = id;
}

#[test]
fn exception_response() {
    let req = Request::read_coils(0x04A1, 1).unwrap();
    request(req, "01 04 A1 00 01");
    assert_eq!(Response::decode(&hex("81 02"), &req), Ok(Err(Exception::IllegalDataAddress)));
}

#[test]
fn words_from_the_wire_equal_words_from_a_slice() {
    let wire = hex("02 2B 00 00 00 64");
    assert_eq!(Words::from_be_bytes(&wire).unwrap(), Words::from(&[555, 0, 100]));
}
