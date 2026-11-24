#![no_main]

use libfuzzer_sys::fuzz_target;
use thermite::Method;

// header and cookie parameters from raw bytes: Latin-1 decoding, repeated headers, the Cookie header
fuzz_target!(|values: (&[u8], &[u8], &[u8])| {
    let (token, tags, cookie) = values;
    let headers = [
        ("x-token", token),
        ("x-tags", tags),
        ("x-tags", token),
        ("cookie", cookie),
    ];
    thermite_fuzz::send(Method::GET, "/headers", &headers, b"");
});
