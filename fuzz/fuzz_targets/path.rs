#![no_main]

use libfuzzer_sys::fuzz_target;
use thermite::Method;

// the path: matching, percent-decoding of each segment, the mount and its file lookup
fuzz_target!(|path: &str| {
    thermite_fuzz::send(Method::GET, &format!("/{path}"), &[], b"");
});
