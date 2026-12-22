# syntax=docker/dockerfile:1
FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock LICENSE ./
COPY crates/ crates/
# The target cache is shared by every checkout built on this machine, and
# cargo goes by modification times: a checkout older than the last build would
# otherwise get that build's binary. Make the sources newer than any cache, in
# the same step: as one of its own it could be cached, and so be older again.
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    find crates -type f -exec touch {} + && cargo build --release --locked -p cctv-installer && cp target/release/cctv-installer /

# Has Compose, which starts the rest.
FROM docker:29-cli
RUN apk add --no-cache curl
COPY --from=build /cctv-installer /usr/local/bin/
ENTRYPOINT ["cctv-installer"]
