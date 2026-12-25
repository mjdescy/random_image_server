FROM rust:1-bookworm AS builder

WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 ris \
    && useradd --system --uid 10001 --gid ris --home-dir /data --shell /usr/sbin/nologin ris \
    && mkdir -p /data /config /images \
    && chown ris:ris /data

COPY --from=builder /src/target/release/random-image-server /usr/local/bin/random-image-server

USER ris
EXPOSE 8080
VOLUME ["/data"]

ENTRYPOINT ["random-image-server"]
CMD ["serve", "--config", "/config/config.jsonc"]
