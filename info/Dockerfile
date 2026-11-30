# syntax=docker/dockerfile:1.7
# IDA Info – Handy-Daten, Standort, Zeitleiste (Rust). Siehe docs/INFO.md
# Build-Kontext ist das Repo-Root:  docker build -f info/Dockerfile .

# pmtiles (Go, statisch) schneidet die Offline-Karte einmalig aus dem Protomaps-Build aus
FROM debian:bookworm-slim AS pmtiles
ARG PMTILES_VERSION=1.31.2
ADD --checksum=sha256:3ed7dbf4ec2e6dfe5e25b6f70d1ffc932729f93c86db353bf514dd71010a312f \
    https://github.com/protomaps/go-pmtiles/releases/download/v${PMTILES_VERSION}/go-pmtiles_${PMTILES_VERSION}_Linux_x86_64.tar.gz /tmp/pmtiles.tgz
RUN tar -xzf /tmp/pmtiles.tgz -C /usr/local/bin pmtiles && /usr/local/bin/pmtiles version

FROM rust:1-slim-bookworm AS build
WORKDIR /src
# erst nur die Abhängigkeiten bauen (bleiben im Cache, solange Cargo.toml/Cargo.lock gleich sind)
COPY info/Cargo.toml info/Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs && cargo build --release --locked && rm -rf src
COPY info/src ./src
RUN touch src/main.rs && cargo build --release --locked && mkdir -p /out/data && cp target/release/info /out/info

# Laufzeit: nur glibc, keine Shell, kein Paketmanager (~45 MB mit pmtiles). TLS-Wurzeln stecken im Programm (rustls + webpki-roots).
FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /out/info /app/info
COPY --from=pmtiles /usr/local/bin/pmtiles /app/pmtiles
COPY --from=build --chown=65532:65532 /out/data /data
COPY frontend/info/ /app/frontend/info/
COPY frontend/css/tokens.css frontend/css/components.css /app/frontend/css/
COPY frontend/fonts/ /app/frontend/fonts/
COPY frontend/launcher/icons/ /app/frontend/launcher/icons/
COPY frontend/dashboard/js/ui.js /app/frontend/dashboard/js/
COPY frontend/dashboard/css/dashboard.css /app/frontend/dashboard/css/
COPY frontend/vendor/leaflet/ /app/frontend/vendor/leaflet/
COPY frontend/vendor/protomaps-leaflet/ /app/frontend/vendor/protomaps-leaflet/
COPY frontend/vendor/qrcode/ /app/frontend/vendor/qrcode/

ENV DATA_DIR=/data FRONTEND_DIR=/app/frontend PORT=8000
VOLUME /data
EXPOSE 8000

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 CMD ["/app/info", "--healthcheck"]

ENTRYPOINT ["/app/info"]
