# syntax=docker/dockerfile:1.7
# IDA WhatsApp – Status und Online-Status deiner WhatsApp-Kontakte für IDA Chats (Rust, whatsapp-rust). Siehe docs/WHATSAPP.md
# Build-Kontext ist das Repo-Root:  docker build -f whatsapp/Dockerfile .

FROM rust:1-slim-bookworm AS build
WORKDIR /src
# erst nur die Abhängigkeiten bauen (bleiben im Cache, solange Cargo.toml/Cargo.lock gleich sind)
COPY whatsapp/Cargo.toml whatsapp/Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs && cargo build --release --locked && rm -rf src
COPY whatsapp/src ./src
RUN touch src/main.rs && cargo build --release --locked && mkdir -p /out/data/media && cp target/release/whatsapp /out/whatsapp

# Laufzeit: nur glibc, keine Shell, kein Paketmanager. TLS-Wurzeln stecken im Programm (rustls + webpki-roots), SQLite ist eingebaut.
FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /out/whatsapp /app/whatsapp
COPY --from=build --chown=65532:65532 /out/data /data

ENV DATA_DIR=/data PORT=8000
VOLUME /data
EXPOSE 8000

HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 CMD ["/app/whatsapp", "--healthcheck"]

ENTRYPOINT ["/app/whatsapp"]
