# IDA Info – Handy-Daten, Standort, Zeitleiste (Rust). Siehe docs/INFO.md
# Build-Kontext ist das Repo-Root:  docker build -f info/Dockerfile .
FROM rust:1-slim-bookworm AS build
WORKDIR /src
# erst nur die Abhängigkeiten bauen (bleiben im Cache, solange Cargo.toml/Cargo.lock gleich sind)
COPY info/Cargo.toml info/Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs && cargo build --release --locked && rm -rf src
COPY info/src ./src
RUN touch src/main.rs && cargo build --release --locked && mkdir -p /out/data && cp target/release/info /out/info

# Laufzeit: nur glibc, keine Shell, kein Paketmanager (~25 MB). TLS-Wurzeln stecken im Programm (rustls + webpki-roots).
FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /out/info /app/info
COPY --from=build --chown=65532:65532 /out/data /data
COPY frontend/info/ /app/frontend/info/
COPY frontend/css/tokens.css frontend/css/components.css /app/frontend/css/
COPY frontend/fonts/ /app/frontend/fonts/
COPY frontend/launcher/icons/ /app/frontend/launcher/icons/
COPY frontend/dashboard/js/ui.js /app/frontend/dashboard/js/
COPY frontend/dashboard/css/dashboard.css /app/frontend/dashboard/css/
COPY frontend/vendor/leaflet/ /app/frontend/vendor/leaflet/
COPY frontend/vendor/qrcode/ /app/frontend/vendor/qrcode/

ENV DATA_DIR=/data FRONTEND_DIR=/app/frontend PORT=8000
VOLUME /data
EXPOSE 8000

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 CMD ["/app/info", "--healthcheck"]

ENTRYPOINT ["/app/info"]
