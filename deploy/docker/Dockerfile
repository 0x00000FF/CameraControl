# syntax=docker/dockerfile:1
FROM node:24-bookworm-slim AS web
WORKDIR /web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
RUN npm run build

FROM ubuntu:26.04 AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential clang cmake nasm pkg-config libssl-dev curl ca-certificates rustup \
    && rm -rf /var/lib/apt/lists/* && rustup default stable
WORKDIR /src
COPY scripts/fetch-models.sh scripts/
RUN scripts/fetch-models.sh /models
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
RUN --mount=type=cache,target=/root/.cargo/registry --mount=type=cache,target=/src/target \
    cargo build --release --locked -p cctv-server && cp target/release/cctv-server /cctv-server

FROM ubuntu:26.04
RUN apt-get update && apt-get install -y --no-install-recommends \
      ffmpeg mesa-va-drivers ca-certificates tzdata \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /cctv-server /usr/local/bin/
COPY --from=build /models /usr/local/share/cctv/models
COPY --from=web /web/out /usr/local/share/cctv/web
ENTRYPOINT ["cctv-server"]
CMD ["--config", "/etc/cctv/config.toml"]
