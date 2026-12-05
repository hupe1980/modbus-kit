//! Server-side request decoding: never panics; a decoded request re-encodes to bytes that
//! decode to the same request (unused coil bits go out as zero, so the bytes may differ).
#![no_main]

use libfuzzer_sys::fuzz_target;
use modbus_kit::Request;

fuzz_target!(|data: &[u8]| {
    if let Ok(request) = Request::decode(data) {
        let mut out = [0; 253];
        let n = request.encode(&mut out).expect("a decoded request encodes");
        assert_eq!(Request::decode(&out[..n]), Ok(request));
        assert_eq!(n, data.len());
    }
});
