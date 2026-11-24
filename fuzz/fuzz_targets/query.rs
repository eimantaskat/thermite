#![no_main]

use libfuzzer_sys::fuzz_target;
use thermite::Method;

// the query string: splitting, percent-decoding, repeated names and validation
fuzz_target!(|query: &str| {
    thermite_fuzz::send(Method::GET, &format!("/query?{query}"), &[], b"");
});
