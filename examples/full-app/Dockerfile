# syntax=docker/dockerfile:1
# built from the workspace root, which holds the thermite crates it depends on:
#   docker build -f examples/full-app/Dockerfile -t full-app .

FROM rust:1.99-slim-trixie AS build
WORKDIR /src
COPY . .
# the caches keep downloaded crates and compiled dependencies between builds
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p full-app \
    && cp target/release/full-app /full-app \
    && mkdir /data

# only glibc and certificates, no shell or package manager, running as an unprivileged user
FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=build /full-app /full-app
COPY --from=build --chown=nonroot:nonroot /data /data
ENV ADDRESS=0.0.0.0:8000 \
    DATABASE_URL=sqlite:/data/app.db
VOLUME /data
EXPOSE 8000
ENTRYPOINT ["/full-app"]
