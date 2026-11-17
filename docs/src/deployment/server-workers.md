# Threads and workers

Python runs one thread of Python code at a time in a process, so uvicorn serves a FastAPI app on every core by starting several processes, `uvicorn --workers 4`, each with its own copy of the app, its own database pool and its own memory.

A Thermite app needs one process.
The server runs on a tokio runtime with one worker thread for each core, and every thread serves requests, taking work from the others when it runs out.
All threads share the one app, its [state](../advanced/events.md) and its database pool.

## Choosing the number of threads

`#[tokio::main]` starts as many threads as the machine has cores.
In a container limited to fewer cores, such as `docker run --cpus 2`, it starts as many as the limit allows, since Rust reads the container's CPU quota on Linux.

To set the number yourself, set `TOKIO_WORKER_THREADS` in the environment, the counterpart of `--workers`:

```console
TOKIO_WORKER_THREADS=2 cargo run --release -p full-app
```

tokio reads it when it builds the runtime, before `main` runs, and a value that is not a number above 0 stops the program with a panic naming the variable.
The [complete app](../full-app.md) leaves the runtime to `#[tokio::main]`:

```rust
{{#include ../../../examples/full-app/src/main.rs:main}}
```

`#[tokio::main]` turns the `async fn main` into a plain `main` that builds a multi-threaded runtime and runs the body on it with `block_on`, which waits for the future on the current thread.
A program that needs the number from somewhere else, such as a settings file, builds the runtime itself with `tokio::runtime::Builder::new_multi_thread()`, `worker_threads(n)` and `enable_all()`, which turns on the timers and the network and signal handling the server needs.

More threads than cores rarely helps: a thread waiting for the database does not hold its core, since `.await` hands the core to another request.
Fewer threads than cores leaves room for other programs on the same machine.

## Blocking work

A worker thread that runs a long computation serves nothing else meanwhile, so CPU-heavy work, such as hashing a password, goes to tokio's blocking thread pool with `spawn_blocking`, as [Concurrency and async](../learn/concurrency.md) explains.
The complete app hashes passwords this way:

```rust
{{#include ../../../examples/full-app/src/password.rs:password}}
```

`spawn_blocking` returns a handle that fails only if the closure panicked, and the closure returns its own `Result`, so `.await??` unwraps both: the first `?` for the task, the second for the hashing.

## More than one process

Running several copies is still useful to survive a crash or to spread load over several machines, and is done by the platform rather than by the app: several containers behind a load balancer, or replicas in Kubernetes.
Each copy then has its own pool, so a database's connection limit is shared among them.
