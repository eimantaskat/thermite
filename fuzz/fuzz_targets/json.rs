#![no_main]

use libfuzzer_sys::fuzz_target;
use thermite::Method;

// a JSON body: parsing, the serde fast path and the validation it falls back to
fuzz_target!(|body: &[u8]| {
    let headers = [("content-type", &b"application/json"[..])];
    thermite_fuzz::send(Method::POST, "/json", &headers, body);
});
