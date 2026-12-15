use std::future::{Future, ready};
use std::sync::Arc;
use std::time::Duration;

use criterion::{BatchSize, Criterion, criterion_group};
use http::StatusCode;
use thermite_core::{MiddlewareStack, Next, Pipeline, RateLimit, RateLimitKey, Request, Response};

use crate::support::{request, runtime};

const MANY_KEYS: usize = 10_000;

struct Limited(MiddlewareStack);

impl Pipeline for Limited {
    fn middleware_stack(&self) -> &MiddlewareStack {
        &self.0
    }

    fn endpoint(&self, _request: Request) -> impl Future<Output = Response> + Send {
        ready(Response::default())
    }
}

// a rate so high that every measured request is let through, so the allowed path is what is timed
fn pipeline(limited: bool) -> Arc<Limited> {
    let mut stack = MiddlewareStack::new();
    if limited {
        let limit = RateLimit::builder(1_000_000, Duration::from_secs(1))
            .burst(u32::MAX)
            .key(|request| request.headers().get("x-client").map(RateLimitKey::from))
            .build()
            .expect("a valid rate limit");
        stack.push(limit);
    }
    Arc::new(Limited(stack))
}

fn from_client(client: usize) -> Request {
    request(
        http::Request::builder()
            .uri("/items")
            .header("x-client", format!("client-{client}")),
        "",
    )
}

fn rate_limit(criterion: &mut Criterion) {
    let runtime = runtime();
    let mut group = criterion.benchmark_group("rate_limit");
    let cases = [
        ("no_limit", pipeline(false), 1),
        ("one_key", pipeline(true), 1),
        ("many_keys", pipeline(true), MANY_KEYS),
    ];
    for (name, pipeline, keys) in cases {
        for client in 0..keys {
            let response = runtime.block_on(Next::start(&pipeline, from_client(client)));
            assert_eq!(response.status(), StatusCode::OK, "{name}");
        }
        let mut next_client = 0;
        group.bench_function(name, |bencher| {
            bencher.to_async(&runtime).iter_batched(
                || {
                    next_client = (next_client + 1) % keys;
                    from_client(next_client)
                },
                |request| Next::start(&pipeline, request),
                BatchSize::SmallInput,
            );
        });
    }
    group.finish();
}

criterion_group!(benches, rate_limit);
