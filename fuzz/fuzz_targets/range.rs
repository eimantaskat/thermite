#![no_main]

use libfuzzer_sys::fuzz_target;
use thermite::Method;

// the Range and conditional headers of a static file
fuzz_target!(|values: (&[u8], &[u8])| {
    let (range, validator) = values;
    let headers = [("range", range), ("if-range", validator)];
    thermite_fuzz::send(Method::GET, "/files/digits.txt", &headers, b"");
});
