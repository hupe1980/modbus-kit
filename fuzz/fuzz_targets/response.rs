//! Response decoding against a request built from the first bytes: never panics; a decoded
//! response re-encodes to bytes that decode to the same response (unused coil bits go out
//! as zero, so the bytes may differ).
#![no_main]

use libfuzzer_sys::fuzz_target;
use modbus_kit::{Request, Response};

fuzz_target!(|data: &[u8]| {
    let Some((&split, rest)) = data.split_first() else { return };
    let (req, pdu) = rest.split_at(usize::from(split).min(rest.len()));
    let Ok(request) = Request::decode(req) else { return };
    if let Ok(Ok(response)) = Response::decode(pdu, &request) {
        let mut out = [0; 253];
        let n = response.encode(&mut out).expect("a decoded response encodes");
        assert_eq!(Response::decode(&out[..n], &request), Ok(Ok(response)));
        assert_eq!(n, pdu.len());
    }
});
