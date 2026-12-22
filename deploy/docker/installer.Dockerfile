# syntax=docker/dockerfile:1
FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock LICENSE ./
COPY crates/ crates/
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    cargo build --release --locked -p cctv-installer && cp target/release/cctv-installer /

# Has Compose and Buildx, which build and start the rest.
FROM docker:29-cli
RUN apk add --no-cache curl
COPY --from=build /cctv-installer /usr/local/bin/
ENTRYPOINT ["cctv-installer"]
