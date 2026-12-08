# Signaling server image (telap2p-signaling only: no GStreamer needed).
# Build from the repository root:
#   docker build -f deploy/Dockerfile -t telap2p-signaling .
# Run locally:
#   docker run --rm -p 8080:8080 telap2p-signaling
#
# Hosts such as Render set PORT; the server binds 0.0.0.0:$PORT unless
# TELAP2P_BIND is set. TLS (wss://) is terminated by the host.

FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p telap2p-signaling

FROM debian:bookworm-slim
RUN useradd --system --no-create-home telap2p
COPY --from=build /src/target/release/telap2p-signaling /usr/local/bin/telap2p-signaling
USER telap2p
ENV PORT=8080 \
    RUST_LOG=info \
    TELAP2P_STUN_URLS=stun:stun.l.google.com:19302
EXPOSE 8080
CMD ["sh", "-c", "export TELAP2P_BIND=\"${TELAP2P_BIND:-0.0.0.0:$PORT}\"; exec telap2p-signaling"]
