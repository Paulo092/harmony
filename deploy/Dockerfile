# Signaling server image (harmony-signaling only: no GStreamer needed).
# Build from the repository root:
#   docker build -f deploy/Dockerfile -t harmony-signaling .
# Run locally:
#   docker run --rm -p 8080:8080 harmony-signaling
#
# Hosts such as Render set PORT; the server binds 0.0.0.0:$PORT unless
# HARMONY_BIND is set. TLS (wss://) is terminated by the host.

FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p harmony-signaling

FROM debian:bookworm-slim
RUN useradd --system --no-create-home harmony
COPY --from=build /src/target/release/harmony-signaling /usr/local/bin/harmony-signaling
USER harmony
ENV PORT=8080 \
    RUST_LOG=info \
    HARMONY_STUN_URLS=stun:stun.l.google.com:19302
EXPOSE 8080
CMD ["sh", "-c", "export HARMONY_BIND=\"${HARMONY_BIND:-0.0.0.0:$PORT}\"; exec harmony-signaling"]
