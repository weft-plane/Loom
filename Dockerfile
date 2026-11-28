# syntax=docker/dockerfile:1

# 1. The web UI
FROM node:22-slim AS ui
WORKDIR /src/ui
COPY ui/package.json ui/package-lock.json ./
RUN npm ci
COPY ui/ ./
RUN npm run build

# 2. The binary, with the UI embedded
FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY --from=ui /src/ui/dist ui/dist
RUN cargo build --release --locked -p loom-server

# 3. A small image to run it
FROM debian:bookworm-slim
RUN useradd --system --uid 10001 --home-dir /data loom && mkdir /data && chown loom /data
COPY --from=build /src/target/release/loom /usr/local/bin/loom
# Inside a container Loom has to listen on all interfaces, so it will not start without a token:
# pass -e LOOM_API_TOKEN=... (or LOOM_ALLOW_INSECURE=1 on a trusted network), and publish the port
# on loopback (-p 127.0.0.1:7070:7070) unless other machines should reach it.
ENV LOOM_LISTEN=0.0.0.0:7070 LOOM_DB=/data/loom.db
USER loom
WORKDIR /data
VOLUME /data
EXPOSE 7070
ENTRYPOINT ["loom"]
