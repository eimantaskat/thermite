// a benchmark that cannot set up has nothing to measure, so setup failures end the run
#![allow(clippy::expect_used)]

mod extraction;
mod http_client;
#[cfg(feature = "rate-limit")]
mod rate_limit;
mod routing;
mod server;
mod support;
mod validation;
#[cfg(feature = "websocket")]
mod websocket;

use criterion::criterion_main;

// the groups of optional features, run only in a build with them
fn feature_benches() {
    #[cfg(feature = "rate-limit")]
    rate_limit::benches();
    #[cfg(feature = "websocket")]
    websocket::benches();
}

criterion_main!(
    routing::benches,
    extraction::benches,
    validation::benches,
    server::benches,
    feature_benches
);
