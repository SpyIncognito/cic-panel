# The CIC relay as a container: configured by CIC_* environment variables (see the README,
# "Run in a container"). Build from the repository root: docker build -t cic-relay .

# The builder matches the toolchain the relay is developed and tested with. The full image (not
# slim) has git, which Cargo needs to fetch the fleet-proto dependency (see .cargo/config.toml).
FROM rust:1.100.0-trixie AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY .cargo .cargo
COPY crates crates
# The portal builds the emblem and the small mark into the binary.
COPY assets assets
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p cic-relay \
    && cp target/release/cic-relay /cic-relay

# The runtime is the same Debian release as the builder, so the glibc matches.
FROM debian:trixie-20261104-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates wget \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --user-group --home-dir /nonexistent \
        --shell /usr/sbin/nologin cic \
    && mkdir -p /data /backups \
    && chown cic:cic /data /backups \
    && chmod 700 /data /backups
COPY --from=builder /cic-relay /usr/local/bin/cic-relay

# Listen on every interface in the container; the host or the proxy decides what is reachable.
# CIC_INVITE_HOST has no default: it is the name members reach this server by.
ENV CIC_SERVER_NAME=CIC \
    CIC_FLEET_LISTEN=0.0.0.0:7443 \
    CIC_ADMIN_LISTEN=0.0.0.0:7444 \
    CIC_DATA_DIR=/data \
    CIC_BACKUP_DIR=/backups \
    RUST_LOG=info

USER cic
WORKDIR /
VOLUME ["/data", "/backups"]
# 7443: the fleet port (TLS). 7444: the admin portal, /healthz and /metrics (plain HTTP).
EXPOSE 7443 7444
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD wget -q -O /dev/null http://127.0.0.1:7444/healthz || exit 1
ENTRYPOINT ["cic-relay"]
CMD ["run"]
