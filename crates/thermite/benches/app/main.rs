// a benchmark that cannot set up has nothing to measure, so setup failures end the run
#![allow(clippy::expect_used)]

mod endpoints;
mod features;
mod support;
#[cfg(feature = "multipart")]
mod uploads;

use criterion::criterion_main;

#[cfg(feature = "multipart")]
criterion_main!(endpoints::benches, features::benches, uploads::benches);
#[cfg(not(feature = "multipart"))]
criterion_main!(endpoints::benches, features::benches);
