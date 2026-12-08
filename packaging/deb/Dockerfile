# Builds the telap2p .deb for Ubuntu 24.04+ / Zorin OS 18+ (v0.1.1).
# Built inside Ubuntu 24.04 so the binaries link against its glibc and
# GStreamer 1.24; a .deb built on a newer distro would not start there.
#
# From the repository root:
#   docker build -f packaging/deb/Dockerfile --output dist .
# Result: dist/telap2p_<version>-1_amd64.deb

FROM ubuntu:24.04 AS build
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
        build-essential ca-certificates curl dpkg-dev pkg-config \
        libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
        libgstreamer-plugins-bad1.0-dev \
        libgtk-4-dev libadwaita-1-dev \
        libpipewire-0.3-dev libclang-dev clang \
    && rm -rf /var/lib/apt/lists/*
ENV PATH=/root/.cargo/bin:$PATH
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
        | sh -s -- -y --profile minimal --default-toolchain stable \
    && cargo install cargo-deb --locked
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p telap2p-media -p telap2p-signaling -p telap2p-desktop \
    && cargo deb -p telap2p-media --no-build --output /out/

FROM scratch
COPY --from=build /out/ /
