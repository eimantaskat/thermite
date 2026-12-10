# Background tasks

A background task runs after the response is sent, so the client doesn't wait for it.
Sending an email after a sign-up is the usual example.
This is FastAPI's `BackgroundTasks`.

This page's app keeps the notifications it sends in a list, so you can see them arrive:

```rust
{{#include ../../../docs_src/src/bin/background_tasks.rs:imports}}

{{#include ../../../docs_src/src/bin/background_tasks.rs:outbox}}
```

## Adding a task

```rust
{{#include ../../../docs_src/src/bin/background_tasks.rs:handler}}
```

A handler that takes `BackgroundTasks` can add tasks to it with `tasks.add`.
A task is any future, here an `async move { ... }` block.
It runs once the response is sent, and tasks run one after another in the order they were added.
A copy of `tasks` moved into a task can add more while the response's tasks run, such as a follow-up once the email is sent; each runs after those already added, within the same [time limit](#seeing-it-run).

`tasks.add` returns a `Result`, so the handler ends it with `?` and returns a `Result` itself.
A task nothing would run is refused with `BackgroundTasksFinished` rather than dropped without a word: one added through a copy kept once the response's tasks have all run, or were dropped by the time limit, a panic or the shutdown, and one added once the request is over without its tasks running, as after an `Err` from the handler or a response that was never sent.
In a handler or a dependency, while the request runs, adding succeeds; a refused one answers 500 through `?`, as any `thermite::Error` does.
A [WebSocket](../advanced/websockets.md) handler has no response for tasks to run after, so tasks it adds don't run, and adding is refused only once the session has ended.

`async move` moves what the block uses, `email` and `outbox`, into the task.
The handler has returned by the time the task runs, so the task has to own its values rather than borrow them from the handler.
The compiler checks this: without `move`, it refuses the block, since the borrowed values would be gone before the task used them.

Tasks can also be added from a [dependency](dependencies.md), by listing `BackgroundTasks` in its `type Needs`.
They join the same list as the handler's.

As in FastAPI, a response the handler returns runs its tasks, even one with an error status such as `(StatusCode::NOT_FOUND, ...)`.
An `Err` from the handler doesn't run them, nor does a request refused before the handler, such as a 422.
A dependency that [closes after the response](dependencies-with-yield.md#when-it-runs) closes once every task has run, those added while the tasks ran included.

## State shared by every request

```rust
{{#include ../../../docs_src/src/bin/background_tasks.rs:app}}
```

`.state(value)` gives the app a value that every request can reach.
A handler takes it as `State<Outbox>`, which holds an `Arc<Outbox>`: a pointer shared by everyone holding a copy, counting them, so the value is dropped when the last one goes.
Copying an `Arc` copies only the pointer, so every request sees the same `Outbox`.
A database pool or a client for another service is shared the same way, in place of a module-level global in Python.

A value shared between threads can't be changed by any of them without a type made for it, such as a lock, which Rust checks at compile time.
`Mutex` is a lock: `lock()` gives access to the list until the end of the statement.
A lock is called poisoned when a thread panicked while holding it; `unwrap_or_else(PoisonError::into_inner)` takes the list anyway, since a list of strings can't be left half changed.

`cargo run -p docs_src --bin background_tasks` runs this page's app, and `main` is the same as in [First steps](first-steps.md).

## Seeing it run

`POST /send-notification/foo@example.com` answers at once:

```json
{"message":"Notification sent in the background"}
```

and `/sent` then answers:

```json
["notification for foo@example.com: some notification"]
```

A task that needs a lot of computing, or calls a library that blocks, belongs in `tokio::task::spawn_blocking` inside the task, so it doesn't hold up the other requests on the same thread.
For work that must survive a restart, or run on another machine, a job queue fits better, as FastAPI's docs also say.

A response's tasks have 5 minutes in all on the server, and a connection runs the tasks of at most 16 responses at once, holding its next request back until one of them ends; [Server settings](../advanced/server-settings.md#background-tasks) changes both.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/background_tasks.rs:test}}
```

`TestClient` runs the tasks before `send` returns, as FastAPI's does, so the test can check what they did right away.
