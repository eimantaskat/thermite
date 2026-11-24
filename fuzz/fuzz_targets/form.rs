#![no_main]

use libfuzzer_sys::fuzz_target;
use thermite::Method;

// an urlencoded body: pairs, percent-decoding, repeated names and validation
fuzz_target!(|body: &[u8]| {
    let headers = [("content-type", &b"application/x-www-form-urlencoded"[..])];
    thermite_fuzz::send(Method::POST, "/form", &headers, body);
});
