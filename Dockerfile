# syntax=docker/dockerfile:1
FROM ubuntu:26.04 AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential clang cmake nasm pkg-config libssl-dev curl ca-certificates rustup \
    && rm -rf /var/lib/apt/lists/* && rustup default stable
WORKDIR /src
COPY scripts/fetch-models.sh scripts/
COPY scripts/person-model/ scripts/person-model/
RUN scripts/fetch-models.sh /models
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
# The target cache is shared by every checkout built on this machine, and
# cargo goes by modification times: a checkout older than the last build would
# otherwise get that build's binary. Make the sources newer than any cache, in
# the same step: as one of its own it could be cached, and so be older again.
RUN --mount=type=cache,target=/root/.cargo/registry --mount=type=cache,target=/src/target \
    find crates -type f -exec touch {} + && cargo build --release --locked -p cctv-server && cp target/release/cctv-server /cctv-server

FROM ubuntu:26.04
RUN apt-get update && apt-get install -y --no-install-recommends \
      ffmpeg mesa-va-drivers ca-certificates tzdata postgresql-client-18 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /cctv-server /usr/local/bin/
COPY --from=build /models /usr/local/share/cctv/models
# Seeds the secrets volume so that any user id can create its key there.
RUN mkdir -m 1777 /secrets
ENTRYPOINT ["cctv-server"]
CMD ["--config", "/etc/cctv/config.toml"]
