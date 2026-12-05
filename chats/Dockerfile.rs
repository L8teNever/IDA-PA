# IDA Chats in Rust (chats/server, Umbau nach docs/CHATS-RUST-PLAN.md) – gleiche Oberfläche, gleiche chats.db, gleicher Port wie das
# Python-Image (chats/Dockerfile). Rückweg: das Python-Image bleibt baubar; weil die Datenbank gleich bleibt, kann man jederzeit zurück.
# Build-Kontext ist das Repo-Root:  docker build -f chats/Dockerfile.rs .
# Bauen auf bookworm, damit das Programm zur glibc des Laufzeit-Images passt.
FROM rust:1-slim-bookworm AS builder
WORKDIR /build/chats
# ida_stats (Statistik) hängt als Pfad-Abhängigkeit am Server; snapdb.ps1 ist ins Programm eingebettet (include_str!)
COPY chats/rust/Cargo.toml rust/Cargo.toml
COPY chats/rust/src/ rust/src/
COPY chats/app/snapdb.ps1 app/snapdb.ps1
COPY chats/server/Cargo.toml chats/server/Cargo.lock chats/server/rustfmt.toml server/
COPY chats/server/resources/ server/resources/
COPY chats/server/src/ server/src/
WORKDIR /build/chats/server
RUN cargo build --release --locked --bin ida-chats && strip target/release/ida-chats

FROM debian:bookworm-slim
ENV FRONTEND_DIR=/app/frontend
# ffmpeg: Sprachaufnahmen nach Ogg/Opus und Sprachnachrichten nach 16-kHz-WAV (Whisper); tini als PID 1
RUN apt-get update && apt-get install -y --no-install-recommends tini ffmpeg ca-certificates && rm -rf /var/lib/apt/lists/*

WORKDIR /app/chats
COPY --from=builder /build/chats/server/target/release/ida-chats /usr/local/bin/ida-chats
# Oberfläche + die gemeinsamen Design-Dateien, Schriften und das Markdown/Link-Modul von IDA (wie im Python-Image)
COPY frontend/chats/ /app/frontend/chats/
COPY frontend/css/tokens.css frontend/css/components.css /app/frontend/css/
COPY frontend/fonts/ /app/frontend/fonts/
COPY frontend/js/ui/dom.js /app/frontend/js/ui/dom.js

RUN useradd --create-home --uid 1000 ida && mkdir -p /data && chown -R ida:ida /app /data
USER ida
# chats.db: gemerkte Nachrichten (dieselbe Datei wie beim Python-Image)
VOLUME /data
EXPOSE 8000

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 CMD ["ida-chats", "--health", "8000"]

# Nur EIN Prozess: der Live-Stream lebt im Speicher.
ENTRYPOINT ["tini", "--"]
CMD ["ida-chats", "--host", "0.0.0.0", "--port", "8000"]
