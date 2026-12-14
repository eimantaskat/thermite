#![no_main]

use libfuzzer_sys::fuzz_target;

// a JSON body without a request around it: the parsers against serde_json and each other, and the decoder against validation
fuzz_target!(|body: &[u8]| {
    thermite_fuzz::check_json(body);
});
