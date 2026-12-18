FROM rust:1.86-bookworm AS builder

RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential \
    clang \
    cmake \
    nasm \
    pkg-config \
    libopus-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src
COPY Cargo.toml Cargo.lock* ./
COPY src ./src
COPY streamu.example.toml ./streamu.example.toml

RUN cargo build --release

FROM debian:bookworm-slim

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    dbus-x11 \
    libopus0 \
    pipewire \
    pipewire-pulse \
    pulseaudio-utils \
    x11-utils \
    xdotool \
    xvfb \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY --from=builder /src/target/release/streamu /usr/local/bin/streamu
COPY docker/entrypoint.sh /usr/local/bin/entrypoint.sh
RUN chmod +x /usr/local/bin/entrypoint.sh

ENV DISPLAY=:99 \
    STREAMU_HOST_NAME="Streamu Docker Sidecar" \
    STREAMU_MAX_INSTANCES=4 \
    STREAMU_WS_PATH="/jellyemu/stream/ws"

ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
