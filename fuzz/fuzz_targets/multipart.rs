#![no_main]

use libfuzzer_sys::fuzz_target;
use thermite::Method;

// a multipart body after a fixed boundary: parts, their headers, files and the limits on them
fuzz_target!(|body: &[u8]| {
    let headers = [("content-type", &b"multipart/form-data; boundary=fuzz"[..])];
    thermite_fuzz::send(Method::POST, "/upload", &headers, body);
});
